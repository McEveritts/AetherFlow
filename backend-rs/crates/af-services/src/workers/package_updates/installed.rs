use super::*;

pub(in crate::workers) fn should_track_package(pkg: &Package) -> bool {
    if pkg.name == "readarr" {
        return true;
    }
    if pkg.update_source.is_empty() {
        return false;
    }
    match pkg.update_source.as_str() {
        "apt" => !pkg.update_package.is_empty(),
        "apt_remote" => !pkg.update_package.is_empty() && !pkg.update_repo_url.is_empty(),
        "grafana" => true,
        "npm" => !pkg.update_package.is_empty(),
        "oci" | "gitea_nightly" | "kasmvnc_preview" => !pkg.update_repo_url.is_empty(),
        "github" | "github_release" | "git_tags" | "git" | "git_commit" | "git_head" => {
            !pkg.version_command.is_empty()
                && (!pkg.update_repo.is_empty() || !pkg.update_repo_url.is_empty())
        }
        "pypi" => !pkg.version_command.is_empty(),
        "retired" | "legacy" | "pinned" | "vendor" => true,
        _ => !pkg.version_command.is_empty(),
    }
}

pub(in crate::workers) fn package_is_installed(pkg: &Package) -> bool {
    if pkg.lock_file.trim().is_empty() {
        return false;
    }
    let resolved = resolve_fs_path(&pkg.lock_file);
    let fs_root = af_models::resolve_package_fs_root(None);
    let bound_root = fs_root.as_deref().filter(|root| resolved.starts_with(root));
    af_models::inspect_receipt_file(&resolved, bound_root).unwrap_or(false)
}

pub fn is_package_installed(pkg: &Package) -> bool {
    package_is_installed(pkg) || crate::is_package_installed(&pkg.name)
}

pub async fn probe_package_update(
    client: &reqwest::Client,
    github_api_base: &str,
    pkg: &Package,
) -> (PackageUpdateRecord, bool) {
    let lifecycle_snapshot = tokio::task::spawn_blocking(capture_package_lifecycle_snapshot)
        .await
        .ok();
    let (discovery_pkg, installed_pkg) =
        if pkg.active_channel_spec.is_none() && !pkg.update_channels.is_empty() {
            (
                af_models::package_for_discovery(pkg),
                af_models::package_for_installed_probe(pkg),
            )
        } else {
            (pkg.clone(), pkg.clone())
        };
    let is_installed = package_is_installed(&discovery_pkg);
    let catalog_key = canonical_update_source_key(github_api_base, &discovery_pkg);
    let pkg_name_for_lookup = discovery_pkg.name.clone();
    let prev_record =
        tokio::task::spawn_blocking(move || get_package_update_map().remove(&pkg_name_for_lookup))
            .await
            .ok()
            .flatten();
    let native = if is_installed {
        super::servarr::Servarr::discover(&discovery_pkg).await
    } else {
        Ok(None)
    };
    let catalog_source = if discovery_pkg.active_channel_spec.is_some() {
        let src = discovery_pkg.update_source.as_str();
        if src == "github_release" || src == "github" {
            "github"
        } else {
            src
        }
    } else {
        effective_update_source_and_apt_package(&discovery_pkg).0
    };
    let (installed_res, latest_res, expected_source_key, update_source) =
        if let Ok(Some(app)) = native {
            (
                Ok(app.version().to_owned()),
                app.latest(client, github_api_base, &discovery_pkg.update_repo)
                    .await,
                app.source_key(&catalog_key),
                "servarr",
            )
        } else {
            let installed = detect_installed_version(&installed_pkg).await;
            // An offline instance may track a different branch from the catalog default.
            let native_prefix = format!("servarr:{catalog_key}|");
            let previous = prev_record
                .as_ref()
                .filter(|r| is_installed && r.source_key.starts_with(&native_prefix));
            if native.is_err() || previous.is_some() {
                (
                    installed,
                    Err(anyhow::anyhow!("App branch unavailable")),
                    previous
                        .map(|r| r.source_key.clone())
                        .unwrap_or(native_prefix),
                    "servarr",
                )
            } else {
                (
                    installed,
                    detect_latest_version(client, github_api_base, &discovery_pkg).await,
                    catalog_key,
                    catalog_source,
                )
            }
        };
    let installed_failed_early = installed_res.is_err()
        || installed_res
            .as_ref()
            .map(|v| v.trim().is_empty())
            .unwrap_or(false);
    let installed_err_msg = installed_res.as_ref().err().map(|e| e.to_string());

    let observed_at = match &latest_res {
        Ok((_, _, obs)) => obs.clone(),
        Err(_) => String::new(),
    };

    let mut record = build_package_update_record_for_source(
        github_api_base,
        update_source,
        &pkg.name,
        is_installed,
        installed_res,
        latest_res
            .as_ref()
            .map(|(v, u, _)| (v.clone(), u.clone()))
            .map_err(|e| anyhow::anyhow!("{}", e)),
        prev_record.as_ref(),
        observed_at,
        &expected_source_key,
    );

    let source_matched = prev_record
        .as_ref()
        .map(|r| {
            !r.source_key.trim().is_empty() && r.source_key.trim() == expected_source_key.trim()
        })
        .unwrap_or(false);

    let listenarr_arch_unsupported = discovery_pkg.name.eq_ignore_ascii_case("listenarr")
        && af_runner::listenarr_release_asset_suffix_for_arch(env::consts::ARCH).is_err();
    if record.latest_version.is_empty()
        && latest_res.is_err()
        && !listenarr_arch_unsupported
        && update_source == "github"
        && !discovery_pkg.update_repo.is_empty()
    {
        let (tag_pat, asset_pat, scheme) = discovery_pkg
            .active_channel_spec
            .as_ref()
            .map(|s| {
                (
                    s.tag_pattern.as_str(),
                    s.asset_pattern.as_str(),
                    s.version_scheme.as_str(),
                )
            })
            .unwrap_or(("", "", ""));
        if let Some((cached_v, cached_u, cached_obs)) = get_cached_github_release_stale_for_spec(
            github_api_base,
            &discovery_pkg.update_repo,
            &discovery_pkg.update_channel,
            tag_pat,
            asset_pat,
            scheme,
        ) {
            if tag_allowed_by_channel_for_source(
                &cached_v,
                &discovery_pkg.update_channel,
                &discovery_pkg.update_source,
            ) {
                record.latest_version = cached_v;
                if record.release_url.is_empty() {
                    record.release_url = cached_u;
                }
                if prev_record.is_none() || !source_matched {
                    record.checked_at = cached_obs;
                }
            }
        }
    }

    let is_retired = matches!(pkg.update_source.as_str(), "retired" | "legacy" | "pinned")
        || pkg.name == "readarr";
    let is_readarr_404 = pkg.name == "readarr"
        && !record.installed_version.is_empty()
        && match &latest_res {
            Err(e) => {
                let msg = e.to_string();
                msg.contains("404") || msg.contains("not found")
            }
            _ => false,
        };

    let installed_failed = installed_failed_early
        || record
            .error
            .to_ascii_lowercase()
            .contains("installed version");

    if is_retired || is_readarr_404 {
        if record.latest_version.is_empty() {
            if pkg.name == "readarr" {
                record.latest_version = "0.4.18.2805".to_string();
            } else if !record.installed_version.is_empty() {
                record.latest_version = record.installed_version.clone();
            }
        }
        if installed_failed {
            if let Some(ref e) = installed_err_msg {
                tracing::warn!(
                    package = %pkg.name,
                    error = %e,
                    "installed version check failed for package"
                );
            }
            record.error = "Installed version could not be confirmed".to_string();
            record.update_available = false;
        } else {
            if !record.installed_version.is_empty() && !record.latest_version.is_empty() {
                record.update_available = record.installed
                    && is_remote_version_newer_for_source(
                        &record.installed_version,
                        &record.latest_version,
                        &pkg.update_source,
                    );
            } else {
                record.update_available = false;
            }
            record.error = String::new();
        }
    }

    let notify = if let Some((probe_db_path, probe_epoch)) = lifecycle_snapshot {
        let record_for_persist = record.clone();
        tokio::task::spawn_blocking(move || {
            persist_and_cache_package_update_for_epoch(
                &record_for_persist,
                &probe_db_path,
                &probe_epoch,
            )
        })
        .await
        .unwrap_or(false)
    } else {
        false
    };
    (record, notify)
}

pub fn resolve_installed_package_version(
    installed_opt: Option<&str>,
    prev_record: Option<&PackageUpdateRecord>,
) -> (String, bool) {
    if let Some(v) = installed_opt {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return (trimmed.to_string(), false);
        }
    }
    let fallback = prev_record
        .map(|r| r.installed_version.trim().to_string())
        .unwrap_or_default();
    let fell_back = !fallback.is_empty();
    (fallback, fell_back)
}

pub async fn detect_installed_package_version(pkg: &Package) -> anyhow::Result<String> {
    detect_installed_version(pkg).await
}

struct StepwiseDirOpenError {
    raw_os_error: Option<i32>,
    message: String,
}

impl StepwiseDirOpenError {
    fn is_not_found(&self) -> bool {
        self.raw_os_error == Some(libc::ENOENT)
    }

    fn is_permission_denied(&self) -> bool {
        matches!(self.raw_os_error, Some(libc::EACCES) | Some(libc::EPERM))
    }
}

#[derive(Debug)]
enum ReceiptReadError {
    PermissionDenied(String),
    InvalidOrUnsafe(String),
}

impl ReceiptReadError {
    fn into_message(self) -> String {
        match self {
            Self::PermissionDenied(msg) | Self::InvalidOrUnsafe(msg) => msg,
        }
    }
}

fn open_dir_nofollow_stepwise_typed(
    dir_path: &Path,
) -> Result<std::os::fd::OwnedFd, StepwiseDirOpenError> {
    use std::os::fd::FromRawFd;
    if !dir_path.is_absolute() {
        return Err(StepwiseDirOpenError {
            raw_os_error: None,
            message: format!("path {:?} is not absolute", dir_path),
        });
    }
    let root_fd = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        let err = std::io::Error::last_os_error();
        return Err(StepwiseDirOpenError {
            raw_os_error: err.raw_os_error(),
            message: format!("failed to open root directory '/': {}", err),
        });
    }
    let mut current_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(root_fd) };

    for comp in dir_path.components() {
        match comp {
            std::path::Component::RootDir | std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => {
                return Err(StepwiseDirOpenError {
                    raw_os_error: None,
                    message: "parent directory traversal ('..') is not permitted".to_string(),
                });
            }
            std::path::Component::Normal(name) => {
                use std::os::fd::AsRawFd;
                use std::os::unix::ffi::OsStrExt;
                let c_name =
                    std::ffi::CString::new(name.as_bytes()).map_err(|e| StepwiseDirOpenError {
                        raw_os_error: None,
                        message: format!("invalid component name {:?}: {}", name, e),
                    })?;
                let next_fd = unsafe {
                    libc::openat(
                        current_fd.as_raw_fd(),
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if next_fd < 0 {
                    let err = std::io::Error::last_os_error();
                    return Err(StepwiseDirOpenError {
                        raw_os_error: err.raw_os_error(),
                        message: format!(
                            "failed to open dir component {:?} in {:?}: {}",
                            name, dir_path, err
                        ),
                    });
                }
                current_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(next_fd) };
            }
            std::path::Component::Prefix(_) => {
                return Err(StepwiseDirOpenError {
                    raw_os_error: None,
                    message: "path prefix is not supported on Unix".to_string(),
                });
            }
        }
    }

    Ok(current_fd)
}

pub fn open_dir_nofollow_stepwise(dir_path: &Path) -> Result<std::os::fd::OwnedFd, String> {
    open_dir_nofollow_stepwise_typed(dir_path).map_err(|err| err.message)
}

fn read_receipt_bounded_nofollow_typed(path: &Path) -> Result<Option<String>, ReceiptReadError> {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    if !path.is_absolute() {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "receipt path {:?} must be absolute",
            path
        )));
    }

    let parent = match path.parent() {
        Some(p) => p,
        None => {
            return Err(ReceiptReadError::InvalidOrUnsafe(format!(
                "receipt path {:?} has no parent",
                path
            )))
        }
    };
    let file_name = match path.file_name() {
        Some(f) => f,
        None => {
            return Err(ReceiptReadError::InvalidOrUnsafe(format!(
                "receipt path {:?} has no file name",
                path
            )))
        }
    };

    let parent_fd = match open_dir_nofollow_stepwise_typed(parent) {
        Ok(fd) => fd,
        Err(err) => {
            if err.is_not_found() {
                return Ok(None);
            }
            if err.is_permission_denied() {
                return Err(ReceiptReadError::PermissionDenied(err.message));
            }
            return Err(ReceiptReadError::InvalidOrUnsafe(err.message));
        }
    };

    let c_file_name = std::ffi::CString::new(file_name.as_bytes()).map_err(|e| {
        ReceiptReadError::InvalidOrUnsafe(format!("invalid file name {:?}: {}", file_name, e))
    })?;

    let mut stat_buf: libc::stat = unsafe { std::mem::zeroed() };
    let fstatat_res = unsafe {
        libc::fstatat(
            parent_fd.as_raw_fd(),
            c_file_name.as_ptr(),
            &mut stat_buf,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };

    if fstatat_res < 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        let msg = format!("fstatat failed for {:?}: {}", path, err);
        if matches!(err.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) {
            return Err(ReceiptReadError::PermissionDenied(msg));
        }
        return Err(ReceiptReadError::InvalidOrUnsafe(msg));
    }

    if (stat_buf.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "receipt {:?} is not a regular file (mode: {:o})",
            path, stat_buf.st_mode
        )));
    }

    if stat_buf.st_size < 0 || stat_buf.st_size > 64 * 1024 {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "receipt {:?} file size ({}) exceeds 64 KiB limit",
            path, stat_buf.st_size
        )));
    }

    let file_fd = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_file_name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if file_fd < 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        let msg = format!("openat failed for {:?}: {}", path, err);
        if matches!(err.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) {
            return Err(ReceiptReadError::PermissionDenied(msg));
        }
        return Err(ReceiptReadError::InvalidOrUnsafe(msg));
    }
    let owned_file_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(file_fd) };

    let mut opened_stat: libc::stat = unsafe { std::mem::zeroed() };
    let fstat_res = unsafe { libc::fstat(owned_file_fd.as_raw_fd(), &mut opened_stat) };
    if fstat_res < 0 {
        let err = std::io::Error::last_os_error();
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "fstat failed on opened receipt {:?}: {}",
            path, err
        )));
    }
    if (opened_stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "opened receipt {:?} is not a regular file (mode: {:o})",
            path, opened_stat.st_mode
        )));
    }
    if opened_stat.st_dev != stat_buf.st_dev || opened_stat.st_ino != stat_buf.st_ino {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "receipt {:?} changed identity between stat and open",
            path
        )));
    }

    let mut file = std::fs::File::from(owned_file_fd);
    let mut content = String::new();
    let mut reader = (&mut file).take(64 * 1024 + 1);
    reader.read_to_string(&mut content).map_err(|e| {
        let msg = format!("reading receipt {:?}: {}", path, e);
        if matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) {
            ReceiptReadError::PermissionDenied(msg)
        } else {
            ReceiptReadError::InvalidOrUnsafe(msg)
        }
    })?;

    if content.len() > 64 * 1024 {
        return Err(ReceiptReadError::InvalidOrUnsafe(format!(
            "receipt {:?} content exceeded 64 KiB limit",
            path
        )));
    }

    Ok(Some(content))
}

pub fn read_receipt_bounded_nofollow(path: &Path) -> Result<Option<String>, String> {
    read_receipt_bounded_nofollow_typed(path).map_err(ReceiptReadError::into_message)
}

struct CandidateReceiptPath {
    logical_path: String,
    resolved_path: PathBuf,
}

fn custom_package_receipt_dirs(package_name: &str) -> &'static [&'static str] {
    match package_name.to_ascii_lowercase().as_str() {
        "filebot" => &["/opt/filebot-node"],
        "listenarr" => &["/opt/Listenarr"],
        "paperless-ngx" => &["/opt/paperless"],
        "calibreweb" => &["/opt/calibre-web"],
        "tautulli" => &["/opt/Tautulli"],
        "sabnzbd" => &["/opt/SABnzbd"],
        "adguardhome" => &["/opt/AdGuardHome"],
        "emby" => &["/opt/emby-server"],
        "homeassistant" => &["/srv/homeassistant"],
        "lidarr" => &["/opt/Lidarr"],
        "nextcloud" => &["/var/www/nextcloud"],
        "ombi" => &["/opt/Ombi"],
        "prowlarr" => &["/opt/Prowlarr"],
        "radarr" => &["/opt/Radarr"],
        "sonarr" => &["/opt/Sonarr"],
        "uptimekuma" => &["/opt/uptime-kuma"],
        _ => &[],
    }
}

fn candidate_af_version_receipt_paths(pkg: &Package) -> Vec<CandidateReceiptPath> {
    static AF_VER_PATH_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(/[A-Za-z0-9_./-]*/\.(?:af-version|af-components\.json))").unwrap()
    });
    let is_filebot = pkg.name.eq_ignore_ascii_case("filebot");
    let mut logical_paths: Vec<String> = Vec::new();
    let mut push_logical = |path: String| {
        if !logical_paths.contains(&path) {
            logical_paths.push(path);
        }
    };

    for dir in custom_package_receipt_dirs(&pkg.name) {
        push_logical(format!("{dir}/.af-version"));
        push_logical(format!("{dir}/.af-components.json"));
    }
    if !is_filebot {
        push_logical(format!("/opt/{}/.af-version", pkg.name));
        push_logical(format!("/opt/{}/.af-components.json", pkg.name));
    }
    push_logical(format!("/var/lib/{}/.af-version", pkg.name));
    push_logical(format!("/var/lib/{}/.af-components.json", pkg.name));
    push_logical(format!("/etc/{}/.af-version", pkg.name));
    push_logical(format!("/etc/{}/.af-components.json", pkg.name));

    for token in pkg.version_command.iter().chain(
        pkg.update_channels
            .values()
            .flat_map(|c| c.version_command.iter()),
    ) {
        for cap in AF_VER_PATH_RE.captures_iter(token) {
            if let Some(m) = cap.get(1) {
                push_logical(m.as_str().to_string());
            }
        }
    }
    if is_filebot {
        logical_paths.retain(|p| {
            !p.ends_with("opt/filebot/.af-version")
                && !p.ends_with("opt/filebot/.af-components.json")
        });
    }

    let mut candidates: Vec<CandidateReceiptPath> = Vec::new();
    let mut push_unique = |logical_path: String, resolved_path: PathBuf| {
        if !candidates.iter().any(|c| c.resolved_path == resolved_path) {
            candidates.push(CandidateReceiptPath {
                logical_path,
                resolved_path,
            });
        }
    };

    if let Some(ref root) = resolve_configured_fs_root() {
        for logical in &logical_paths {
            let rel = logical.trim_start_matches('/');
            push_unique(logical.clone(), root.join(rel));
        }
    }
    for logical in logical_paths {
        let resolved = resolve_fs_path(&logical);
        push_unique(logical, resolved);
    }
    candidates
}

fn parse_receipt_version(contents: &str, version_regex: &str) -> Option<String> {
    let version = extract_version(contents, version_regex);
    if version.is_empty() {
        let t = contents.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
        None
    } else {
        Some(version)
    }
}

fn should_use_runner_for_receipt_fallback() -> bool {
    if !af_runner::is_runner_available() {
        return false;
    }
    if resolve_configured_fs_root().is_some() {
        return env::var("AETHERFLOW_RUNNER_SOCK")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
    }
    true
}

pub(in crate::workers) async fn read_af_version_receipt_with_runner_fallback(
    pkg: &Package,
) -> Option<String> {
    let candidates = candidate_af_version_receipt_paths(pkg);
    let mut logged_permission_denial = false;
    let mut runner_failed_unavailable = false;

    for candidate in candidates {
        match read_receipt_bounded_nofollow_typed(&candidate.resolved_path) {
            Ok(Some(contents)) => {
                if let Some(version) = parse_receipt_version(&contents, &pkg.version_regex) {
                    return Some(version);
                }
            }
            Ok(None) => continue,
            Err(ReceiptReadError::InvalidOrUnsafe(e)) => {
                tracing::warn!(
                    path = %candidate.resolved_path.display(),
                    error = %e,
                    "rejected insecure or invalid receipt"
                );
                continue;
            }
            Err(ReceiptReadError::PermissionDenied(e)) => {
                if !logged_permission_denial {
                    tracing::debug!(
                        package = %pkg.name,
                        path = %candidate.resolved_path.display(),
                        error = %e,
                        "direct receipt read denied by permissions; falling back to privileged runner"
                    );
                    logged_permission_denial = true;
                }
                if runner_failed_unavailable {
                    continue;
                }
                if !should_use_runner_for_receipt_fallback() {
                    tracing::warn!(
                        package = %pkg.name,
                        path = %candidate.resolved_path.display(),
                        error = %e,
                        "direct receipt read denied and privileged runner fallback is unavailable"
                    );
                    runner_failed_unavailable = true;
                    continue;
                }
                match af_runner::read_package_receipt_via_runner(
                    &pkg.name,
                    Some(&candidate.logical_path),
                )
                .await
                {
                    Ok(Some(contents)) => {
                        if let Some(version) = parse_receipt_version(&contents, &pkg.version_regex)
                        {
                            return Some(version);
                        }
                    }
                    Ok(None) => continue,
                    Err(af_runner::PackageReceiptRunnerError::Rejected(runner_err)) => {
                        tracing::warn!(
                            package = %pkg.name,
                            path = %candidate.resolved_path.display(),
                            error = %runner_err,
                            "rejected insecure or invalid receipt via privileged runner"
                        );
                        continue;
                    }
                    Err(af_runner::PackageReceiptRunnerError::Unavailable(runner_err)) => {
                        tracing::warn!(
                            package = %pkg.name,
                            path = %candidate.resolved_path.display(),
                            error = %runner_err,
                            "privileged runner receipt fallback failed"
                        );
                        runner_failed_unavailable = true;
                        continue;
                    }
                }
            }
        }
    }
    None
}

pub(in crate::workers) fn resolve_git_dir_for_probe(logical_path: &str) -> Option<PathBuf> {
    let clean = logical_path.trim_start_matches('/');
    let candidates = [
        resolve_configured_fs_root().map(|r| r.join(clean)),
        Some(resolve_fs_path(logical_path)),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub(in crate::workers) async fn probe_live_git_version(
    pkg: &Package,
    _budget: Duration,
) -> Option<Result<String, anyhow::Error>> {
    // Cloudplow's checkout is private to root because it also holds rclone configuration.
    if pkg.name == "cloudplow"
        && resolve_configured_fs_root().is_none()
        && af_runner::is_runner_available()
    {
        return Some(af_runner::probe_package_version_via_runner(&pkg.name).await);
    }

    if pkg.name == "piped" || pkg.update_repo.eq_ignore_ascii_case("TeamPiped/Piped") {
        let fe_dir = resolve_git_dir_for_probe("/opt/piped/frontend/.git")
            .or_else(|| resolve_git_dir_for_probe("/opt/piped/.git"));
        let be_dir = resolve_git_dir_for_probe("/opt/piped/backend/.git")
            .or_else(|| resolve_git_dir_for_probe("/opt/piped-backend/.git"));
        let pr_dir = resolve_git_dir_for_probe("/opt/piped/proxy/.git")
            .or_else(|| resolve_git_dir_for_probe("/opt/piped-proxy/.git"));

        if fe_dir.is_some() || be_dir.is_some() || pr_dir.is_some() {
            let (Some(fe), Some(be), Some(pr)) = (fe_dir, be_dir, pr_dir) else {
                return Some(Err(anyhow::anyhow!(
                    "Incomplete or failed live git probe for piped components"
                )));
            };

            let fe_res = af_runner::probe_metadata::resolve_git_head_commit_nofollow(&fe)
                .map_err(|e| anyhow::anyhow!("piped frontend git probe failed: {}", e));
            let be_res = af_runner::probe_metadata::resolve_git_head_commit_nofollow(&be)
                .map_err(|e| anyhow::anyhow!("piped backend git probe failed: {}", e));
            let pr_res = af_runner::probe_metadata::resolve_git_head_commit_nofollow(&pr)
                .map_err(|e| anyhow::anyhow!("piped proxy git probe failed: {}", e));

            match (fe_res, be_res, pr_res) {
                (Ok(fe_sha), Ok(be_sha), Ok(pr_sha)) => Some(Ok(format!(
                    "frontend:{},backend:{},proxy:{}",
                    fe_sha.to_ascii_lowercase(),
                    be_sha.to_ascii_lowercase(),
                    pr_sha.to_ascii_lowercase()
                ))),
                _ => Some(Err(anyhow::anyhow!(
                    "Incomplete or failed live git probe for piped components"
                ))),
            }
        } else {
            None
        }
    } else if pkg.update_source.eq_ignore_ascii_case("git") {
        let mut git_candidates = Vec::new();
        if pkg.name.eq_ignore_ascii_case("calibreweb") {
            git_candidates.push("/opt/calibre-web/.git".to_string());
        } else if pkg.name.eq_ignore_ascii_case("tautulli") {
            git_candidates.push("/opt/Tautulli/.git".to_string());
        }
        git_candidates.push(format!("/opt/{}/source/.git", pkg.name));
        git_candidates.push(format!("/opt/{}/.git", pkg.name));
        git_candidates
            .iter()
            .find_map(|p| resolve_git_dir_for_probe(p))
            .map(|git_dir| {
                af_runner::probe_metadata::resolve_git_head_commit_nofollow(&git_dir)
                    .map_err(|e| anyhow::anyhow!("{}", e))
            })
    } else {
        None
    }
}

pub(in crate::workers) fn is_regular_executable(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.file_type().is_file() && (meta.permissions().mode() & 0o111) != 0 {
            return true;
        }
        if meta.file_type().is_symlink() {
            let path_str = path.to_string_lossy();
            if path_str.starts_with("/bin/")
                || path_str.starts_with("/sbin/")
                || path_str.starts_with("/usr/bin/")
                || path_str.starts_with("/usr/sbin/")
                || path_str.starts_with("/usr/local/bin/")
                || path_str.starts_with("/usr/local/sbin/")
            {
                if let Ok(target_meta) = fs::metadata(path) {
                    if target_meta.file_type().is_file()
                        && (target_meta.permissions().mode() & 0o111) != 0
                    {
                        if let Ok(canonical) = fs::canonicalize(path) {
                            let can_str = canonical.to_string_lossy();
                            if !can_str.starts_with("/tmp")
                                && !can_str.starts_with("/var/tmp")
                                && !can_str.starts_with("/dev/shm")
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        meta.file_type().is_file()
    }
}

pub(in crate::workers) fn dir_has_runtime_files(dir_path: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir_path) else {
        return false;
    };
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let lower = name_str.to_ascii_lowercase();

        if lower == ".af-version" || lower == ".af-components.json" || lower == "." || lower == ".."
        {
            continue;
        }

        if lower.ends_with(".lock")
            || lower.ends_with(".log")
            || lower.ends_with(".tmp")
            || lower.ends_with(".pid")
            || lower.ends_with(".bak")
            || lower.ends_with(".json")
            || lower.ends_with(".txt")
            || lower.ends_with(".conf")
            || lower.ends_with(".ini")
            || lower.ends_with(".yaml")
            || lower.ends_with(".yml")
            || lower.ends_with(".toml")
            || lower.ends_with(".db")
            || lower.ends_with(".sqlite")
        {
            continue;
        }

        if let Ok(meta) = fs::symlink_metadata(&entry_path) {
            if meta.file_type().is_dir() {
                if name_str == "bin" && dir_has_runtime_files(&entry_path) {
                    return true;
                }
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.file_type().is_file() && (meta.permissions().mode() & 0o111) != 0 {
                    return true;
                }
            }
            #[cfg(not(unix))]
            {
                if meta.file_type().is_file() {
                    return true;
                }
            }
        }
    }
    false
}

pub(in crate::workers) fn tokenize_systemd_command(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if in_double => {
                if let Some(&next_c) = chars.peek() {
                    if next_c == '"' || next_c == '\\' || next_c == '$' || next_c == '`' {
                        chars.next();
                        cur.push(next_c);
                        continue;
                    }
                }
                cur.push('\\');
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    tokens.push(cur);
                    cur = String::new();
                }
            }
            c => {
                cur.push(c);
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

pub fn is_valid_systemd_service_unit(resolved_unit_path: &Path, pkg: &Package) -> bool {
    let content = match read_receipt_bounded_nofollow(resolved_unit_path) {
        Ok(Some(c)) => c,
        _ => return false,
    };

    if content.trim().is_empty() {
        return false;
    }

    let mut exec_commands: Vec<String> = Vec::new();
    let mut working_directory: Option<PathBuf> = None;
    let mut current_section = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }

        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();

        if (key == "ExecStart" || key == "WorkingDirectory") && current_section != "Service" {
            return false;
        }

        if current_section != "Service" {
            continue;
        }

        if key == "WorkingDirectory" {
            if !val.is_empty() {
                working_directory = Some(PathBuf::from(val));
            }
            continue;
        }

        if key == "ExecStart" {
            if val.is_empty() {
                exec_commands.clear();
            } else {
                exec_commands.push(val.to_string());
            }
            continue;
        }
    }

    if exec_commands.is_empty() {
        return false;
    }

    const INTERPRETERS: &[&str] = &[
        "sh", "bash", "dash", "zsh", "env", "python", "python3", "python2", "node", "nodejs",
        "java", "ruby", "perl", "php", "dotnet",
    ];

    for cmd_str in &exec_commands {
        let mut raw = cmd_str.as_str();
        while raw.starts_with(['-', '@', '+', '!']) {
            raw = raw[1..].trim_start();
        }
        if raw.is_empty() {
            return false;
        }

        let tokens = tokenize_systemd_command(raw);
        if tokens.is_empty() {
            return false;
        }

        let exec_bin = &tokens[0];
        let resolved_exec = resolve_fs_path(exec_bin);
        if !is_regular_executable(&resolved_exec) {
            return false;
        }

        let bin_name = Path::new(exec_bin)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(exec_bin)
            .to_ascii_lowercase();

        let is_interpreter = INTERPRETERS.contains(&bin_name.as_str());

        if is_interpreter {
            for arg in &tokens[1..] {
                if arg.starts_with('-') {
                    continue;
                }
                let cand_path = if arg.starts_with('/') {
                    Some(PathBuf::from(arg))
                } else if let Some(ref wd) = working_directory {
                    Some(wd.join(arg))
                } else if arg.contains('.') || arg.contains('/') {
                    Some(PathBuf::from(arg))
                } else {
                    None
                };

                if let Some(p) = cand_path {
                    let resolved_p = resolve_fs_path(&p.to_string_lossy());
                    let is_file = fs::symlink_metadata(&resolved_p)
                        .map(|m| m.file_type().is_file())
                        .unwrap_or(false);
                    if !is_file {
                        return false;
                    }
                    break;
                }
            }

            let mut secondary_evidence = false;

            if pkg.name.eq_ignore_ascii_case("filebot") {
                let resolved_app = resolve_fs_path("/opt/filebot-node/server/app.js");
                if fs::symlink_metadata(&resolved_app)
                    .map(|m| m.file_type().is_file())
                    .unwrap_or(false)
                {
                    secondary_evidence = true;
                }
            }

            let candidate_dirs = [
                format!("/opt/{}", pkg.name),
                format!("/opt/{}/bin", pkg.name),
                format!("/var/lib/{}", pkg.name),
                format!("/etc/{}", pkg.name),
            ];
            for dir in &candidate_dirs {
                let resolved_dir = resolve_fs_path(dir);
                if dir_has_runtime_files(&resolved_dir) {
                    secondary_evidence = true;
                    break;
                }
            }

            if !secondary_evidence {
                let bin_paths = [
                    format!("/usr/local/bin/{}", pkg.name),
                    format!("/usr/bin/{}", pkg.name),
                    format!("/opt/{}/{}", pkg.name, pkg.name),
                    format!("/opt/{}/bin/{}", pkg.name, pkg.name),
                ];
                for b in &bin_paths {
                    let resolved_b = resolve_fs_path(b);
                    if is_regular_executable(&resolved_b) {
                        secondary_evidence = true;
                        break;
                    }
                }
            }

            if !secondary_evidence {
                let (update_source, apt_pkg) = effective_update_source_and_apt_package(pkg);
                let non_apt_package_field = matches!(
                    update_source.trim().to_ascii_lowercase().as_str(),
                    "pinned" | "retired" | "vendor" | "pypi"
                );
                if (matches!(update_source, "apt" | "apt_remote" | "grafana")
                    || (!non_apt_package_field && !pkg.update_package.is_empty()))
                    && !apt_pkg.is_empty()
                {
                    let mut cmd = std::process::Command::new("dpkg-query");
                    if let Some(ref root) = resolve_configured_fs_root() {
                        let dpkg_dir = root.join("var/lib/dpkg");
                        if dpkg_dir.exists() {
                            cmd.arg(format!("--admindir={}", dpkg_dir.display()));
                        }
                    }
                    cmd.args(["-W", "-f=${Status}", apt_pkg]);
                    if let Ok(out) = cmd.output() {
                        if out.status.success() {
                            let status_str = String::from_utf8_lossy(&out.stdout);
                            if status_str.trim() == "install ok installed" {
                                secondary_evidence = true;
                            }
                        }
                    }
                }
            }

            if !secondary_evidence {
                return false;
            }
        }
    }

    true
}

pub(in crate::workers) fn has_independent_runtime_evidence(pkg: &Package) -> bool {
    if !is_package_installed(pkg) {
        return false;
    }

    if pkg.name.eq_ignore_ascii_case("filebot") {
        let resolved_app = resolve_fs_path("/opt/filebot-node/server/app.js");
        if fs::symlink_metadata(&resolved_app)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false)
        {
            return true;
        }
    }

    // 1. Systemd unit file exists and is valid
    let mut unit_paths = vec![
        format!("/etc/systemd/system/{}.service", pkg.name),
        format!("/lib/systemd/system/{}.service", pkg.name),
    ];
    if !pkg.service_name.is_empty() {
        let u_str = if pkg.service_name.ends_with(".service") {
            pkg.service_name.clone()
        } else {
            format!("{}.service", pkg.service_name)
        };
        unit_paths.push(format!("/etc/systemd/system/{}", u_str));
        unit_paths.push(format!("/lib/systemd/system/{}", u_str));
    }
    for u in &unit_paths {
        let resolved = resolve_fs_path(u);
        if is_valid_systemd_service_unit(&resolved, pkg) {
            return true;
        }
    }

    // 2. Binary exists
    let bin_paths = [
        format!("/usr/local/bin/{}", pkg.name),
        format!("/usr/bin/{}", pkg.name),
        format!("/opt/{}/{}", pkg.name, pkg.name),
        format!("/opt/{}/bin/{}", pkg.name, pkg.name),
    ];
    for b in &bin_paths {
        let resolved = resolve_fs_path(b);
        if is_regular_executable(&resolved) {
            return true;
        }
    }
    if let Some(cmd_prog) = pkg.version_command.first() {
        if cmd_prog.starts_with('/') && !cmd_prog.ends_with("/cat") {
            let resolved = resolve_fs_path(cmd_prog);
            if is_regular_executable(&resolved) {
                return true;
            }
        }
    }

    // 3. Install directory contains actual runtime files beyond .af-version and .af-components.json
    if pkg.name.eq_ignore_ascii_case("nextcloud") {
        let resolved_vp = resolve_fs_path("/var/www/nextcloud/version.php");
        if fs::symlink_metadata(&resolved_vp)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false)
        {
            return true;
        }
    }
    let mut candidate_dirs = vec![
        format!("/opt/{}", pkg.name),
        format!("/opt/{}/bin", pkg.name),
        format!("/opt/{}/.venv/bin", pkg.name),
        format!("/var/lib/{}", pkg.name),
        format!("/etc/{}", pkg.name),
    ];
    for dir in custom_package_receipt_dirs(&pkg.name) {
        candidate_dirs.push((*dir).to_string());
        candidate_dirs.push(format!("{dir}/bin"));
        candidate_dirs.push(format!("{dir}/.venv/bin"));
    }
    for dir in &candidate_dirs {
        let resolved = resolve_fs_path(dir);
        if dir_has_runtime_files(&resolved) {
            return true;
        }
    }

    // 4. Verified dpkg-query installed status for APT-backed sources
    let (update_source, apt_pkg) = if pkg.active_channel_spec.is_some() {
        (pkg.update_source.as_str(), pkg.update_package.as_str())
    } else {
        effective_update_source_and_apt_package(pkg)
    };
    if matches!(update_source, "apt" | "apt_remote" | "grafana") && !apt_pkg.is_empty() {
        let mut cmd = std::process::Command::new("dpkg-query");
        if let Some(ref root) = resolve_configured_fs_root() {
            let dpkg_dir = root.join("var/lib/dpkg");
            if dpkg_dir.exists() {
                cmd.arg(format!("--admindir={}", dpkg_dir.display()));
            }
        }
        cmd.args(["-W", "-f=${Status}", apt_pkg]);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let status_str = String::from_utf8_lossy(&out.stdout);
                if status_str.trim() == "install ok installed" {
                    return true;
                }
            }
        }
    }

    false
}

pub(in crate::workers) fn apt_receipt_matches_live_debian_revision(
    update_source: &str,
    receipt_ver: &str,
    live_ver: &str,
) -> bool {
    af_release::lifecycle::apt_receipt_matches_live_debian_revision(
        update_source,
        receipt_ver,
        live_ver,
    )
}

pub async fn probe_installed_package_version_strict(pkg: &Package) -> anyhow::Result<String> {
    let owned_probe_pkg = if pkg.active_channel_spec.is_none() && !pkg.update_channels.is_empty() {
        Some(af_models::package_for_installed_probe(pkg))
    } else {
        None
    };
    let pkg = owned_probe_pkg.as_ref().unwrap_or(pkg);

    // These packages keep their binaries, Git checkout or receipts in private service trees.
    // Compare the live version and receipt together where both are readable.
    if matches!(
        pkg.name.as_str(),
        "sonarr"
            | "radarr"
            | "lidarr"
            | "prowlarr"
            | "flaresolverr"
            | "requestrr"
            | "vaultwarden"
            | "librespeed"
            | "invidious"
    ) && resolve_configured_fs_root().is_none()
        && af_runner::is_runner_available()
    {
        // Probe the build that is installed, which may differ from the selected channel.
        let installed_channel = if pkg.installed_channel.trim().is_empty() {
            pkg.selected_channel.as_str()
        } else {
            pkg.installed_channel.as_str()
        };
        return af_runner::verified_package_version_via_runner_for_channel(
            &pkg.name,
            installed_channel,
        )
        .await;
    }
    let receipt_opt = read_af_version_receipt_with_runner_fallback(pkg).await;
    let cmd_only_reads_af_ver = pkg
        .version_command
        .first()
        .map(|s| s == "cat")
        .unwrap_or(false)
        && pkg
            .version_command
            .iter()
            .any(|arg| arg.contains(".af-version"));

    if let Some(git_res) = probe_live_git_version(pkg, Duration::from_secs(5)).await {
        match git_res {
            Ok(live_git_ver) => {
                if let Some(ref receipt_ver) = receipt_opt {
                    if !af_release::lifecycle::versions_match_target(receipt_ver, &live_git_ver)
                        && !af_release::lifecycle::versions_match_target(&live_git_ver, receipt_ver)
                    {
                        anyhow::bail!(
                            "Stale or mismatched .af-version receipt ({receipt_ver}) vs live git state ({live_git_ver})"
                        );
                    }
                }
                return Ok(live_git_ver);
            }
            Err(e) => return Err(e),
        }
    }

    // When the installed channel's spec uses source `git` or scheme `commit`,
    // prefer `.git` HEAD (checked above) or the `.af-version` receipt over
    // app-reported static versions (e.g. dispatcharr `version.py`, pyload
    // importlib metadata, jellyseerr `package.json`, calibreweb `constants.py`).
    let prefer_commit_receipt = pkg.active_channel_spec.as_ref().is_some_and(|spec| {
        spec.update_source.eq_ignore_ascii_case("git")
            || spec.version_scheme.eq_ignore_ascii_case("commit")
    });
    if prefer_commit_receipt && !pkg.update_source.eq_ignore_ascii_case("gitea_nightly") {
        if let Some(receipt_ver) = receipt_opt {
            if !has_independent_runtime_evidence(pkg) {
                anyhow::bail!(
                    "No independent runtime evidence found alongside .af-version receipt"
                );
            }
            return Ok(receipt_ver);
        }
    }

    let (update_source, effective_apt_pkg) = if pkg.active_channel_spec.is_some() {
        (pkg.update_source.as_str(), pkg.update_package.as_str())
    } else {
        effective_update_source_and_apt_package(pkg)
    };
    let is_apt_like = matches!(update_source, "apt" | "apt_remote" | "grafana");
    let has_live_command =
        !cmd_only_reads_af_ver && (!pkg.version_command.is_empty() || is_apt_like);
    let live_res = if has_live_command {
        let raw_live =
            if matches!(update_source, "apt_remote" | "grafana") && !effective_apt_pkg.is_empty() {
                let mut dpkg_pkg = pkg.clone();
                dpkg_pkg.update_source = "apt".to_string();
                dpkg_pkg.update_package = effective_apt_pkg.to_string();
                dpkg_pkg.active_channel_spec = None;
                match run_live_version_command(&dpkg_pkg, Duration::from_secs(10)).await {
                    Ok(v) => Ok(v),
                    Err(dpkg_err) if !pkg.version_command.is_empty() && !cmd_only_reads_af_ver => {
                        run_live_version_command(pkg, Duration::from_secs(10))
                            .await
                            .map_err(|_| dpkg_err)
                    }
                    Err(dpkg_err) => Err(dpkg_err),
                }
            } else {
                run_live_version_command(pkg, Duration::from_secs(10)).await
            };
        let normalized_live = raw_live.and_then(|v| {
            if pkg.name.eq_ignore_ascii_case("kasmvnc") {
                af_runner::probe_metadata::enrich_kasmvnc_portable_version(&v, &resolve_fs_path)
                    .map_err(anyhow::Error::msg)
            } else if pkg.name.eq_ignore_ascii_case("nextcloud") {
                Ok(af_runner::probe_metadata::normalize_nextcloud_version_string(&v))
            } else {
                Ok(v)
            }
        });
        Some(normalized_live)
    } else {
        None
    };

    let apt_compat_source = if is_apt_like {
        "apt"
    } else {
        pkg.update_source.as_str()
    };

    let is_installed_nightly = normalize_update_channel(&pkg.installed_channel) == "nightly"
        || pkg.active_channel_spec.is_some()
        || normalize_update_channel(&pkg.update_channel) == "nightly";

    match (live_res, receipt_opt) {
        (Some(Ok(live_ver)), Some(receipt_ver)) => {
            let direct_match =
                af_release::lifecycle::versions_match_target(&receipt_ver, &live_ver)
                    || af_release::lifecycle::package_version_matches_target(
                        &pkg.name,
                        &live_ver,
                        &receipt_ver,
                    );
            let apt_legacy_match = apt_receipt_matches_live_debian_revision(
                apt_compat_source,
                &receipt_ver,
                &live_ver,
            );
            if !direct_match && !apt_legacy_match {
                anyhow::bail!(
                    "Stale or mismatched .af-version receipt ({receipt_ver}) vs live runtime ({live_ver})"
                );
            }
            if is_installed_nightly && direct_match && receipt_ver != live_ver {
                return Ok(receipt_ver);
            }
            Ok(live_ver)
        }
        (Some(Ok(live_ver)), None) => Ok(live_ver),
        (Some(Err(e)), Some(receipt_ver))
            if pkg.name.eq_ignore_ascii_case("gitea")
                && prefer_commit_receipt
                && is_git_commit_sha(&receipt_ver)
                && has_independent_runtime_evidence(pkg) =>
        {
            tracing::debug!(
                package = %pkg.name,
                error = %e,
                "gitea commit-channel live command unavailable; falling back to verified receipt"
            );
            Ok(receipt_ver)
        }
        (Some(Err(e)), _) => Err(e),
        (None, Some(receipt_ver)) => {
            if !has_independent_runtime_evidence(pkg) {
                anyhow::bail!(
                    "No independent runtime evidence found alongside .af-version receipt"
                );
            }
            Ok(receipt_ver)
        }
        (None, None) => {
            anyhow::bail!(
                "no installed version probe configured or available for {}",
                pkg.name
            );
        }
    }
}

#[cfg(test)]
mod installed_probe_tests {
    use super::*;
    use crate::inventory_regressions::{isolated, Fixture};

    #[tokio::test]
    async fn retired_failed_installed_probe_returns_fixed_public_summary_without_raw_stderr() {
        if !isolated(
            "workers::package_updates::installed::installed_probe_tests::retired_failed_installed_probe_returns_fixed_public_summary_without_raw_stderr",
        ) {
            return;
        }
        let _fixture = Fixture::new();
        af_db::init_db().unwrap();
        ensure_app_updates_columns();

        let client = build_github_http_client();
        let pkg = Package {
            name: "readarr".into(),
            update_source: "retired".into(),
            version_command: vec!["/bin/false".into()],
            ..Default::default()
        };

        let (rec, _) = probe_package_update(&client, "https://api.github.com", &pkg).await;
        assert_eq!(rec.error, "Installed version could not be confirmed");
        assert!(!rec.update_available);
        assert!(
            !rec.error
                .to_ascii_lowercase()
                .contains("installed version check failed"),
            "must not emit raw probe failure prefix: {}",
            rec.error
        );
    }

    #[cfg(unix)]
    struct RestoreModeGuard(PathBuf, u32);

    #[cfg(unix)]
    impl Drop for RestoreModeGuard {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
        }
    }

    #[derive(Default)]
    struct RecordedEvents {
        levels: std::sync::Mutex<Vec<(tracing::Level, String)>>,
    }

    impl RecordedEvents {
        fn count_at(&self, level: tracing::Level) -> usize {
            self.levels
                .lock()
                .unwrap()
                .iter()
                .filter(|(lvl, _)| *lvl == level)
                .count()
        }
    }

    struct LevelCaptureSubscriber(std::sync::Arc<RecordedEvents>);

    struct MessageVisitor(String);

    impl tracing::field::Visit for MessageVisitor {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "message" {
                self.0 = value.to_string();
            }
        }
    }

    impl tracing::Subscriber for LevelCaptureSubscriber {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = MessageVisitor(String::new());
            event.record(&mut visitor);
            self.0
                .levels
                .lock()
                .unwrap()
                .push((*event.metadata().level(), visitor.0));
        }

        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[cfg(unix)]
    async fn spawn_mock_receipt_runner(
        sock_path: &Path,
        handler: impl Fn(af_runner::PackageReceiptReadRunnerRequest) -> (u16, String)
            + Send
            + Sync
            + 'static,
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = fs::remove_file(sock_path);
        let listener = tokio::net::UnixListener::bind(sock_path).unwrap();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = std::sync::Arc::clone(&hits);
        let handler = std::sync::Arc::new(handler);
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let handler = std::sync::Arc::clone(&handler);
                        tokio::spawn(async move {
                            let mut buf = vec![0u8; 4096];
                            let n = stream.read(&mut buf).await.unwrap_or(0);
                            let raw = String::from_utf8_lossy(&buf[..n]);
                            let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("");
                            let req: af_runner::PackageReceiptReadRunnerRequest =
                                serde_json::from_str(body_str).unwrap();
                            let (status, body) = handler(req);
                            let reason = match status {
                                200 => "OK",
                                403 => "Forbidden",
                                422 => "Unprocessable Entity",
                                _ => "Error",
                            };
                            let resp = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        });
                    }
                }
            }
        });
        (hits, stop_tx, task)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn permission_denied_receipt_uses_runner_fallback_without_warn() {
        use std::os::unix::fs::PermissionsExt;
        use tracing::instrument::WithSubscriber;

        if !isolated(
            "workers::package_updates::installed::installed_probe_tests::permission_denied_receipt_uses_runner_fallback_without_warn",
        ) {
            return;
        }
        if unsafe { libc::geteuid() == 0 } {
            // Root bypasses DAC mode 0000; this test exercises unprivileged EACCES fallback.
            return;
        }

        let fixture = Fixture::new();
        let private_dir = fixture.root.join("var/lib/notifiarr");
        fs::create_dir_all(&private_dir).unwrap();
        fs::write(private_dir.join(".af-version"), "0.8.5\n").unwrap();
        fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore = RestoreModeGuard(private_dir.clone(), 0o700);

        // Confirm direct read truly hits EACCES.
        let direct = read_receipt_bounded_nofollow_typed(&private_dir.join(".af-version"));
        assert!(
            matches!(direct, Err(ReceiptReadError::PermissionDenied(_))),
            "expected kernel EACCES on 0000 dir, got: {direct:?}"
        );

        let sock_path = fixture.root.join("r.sock");
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received_bg = std::sync::Arc::clone(&received);
        let (hits, stop_tx, server) = spawn_mock_receipt_runner(&sock_path, move |req| {
            received_bg
                .lock()
                .unwrap()
                .push((req.package_id.clone(), req.receipt_path.clone()));
            let payload = if req.receipt_path.as_deref() == Some("/var/lib/notifiarr/.af-version") {
                serde_json::to_string(&af_runner::PackageReceiptReadResult {
                    found: true,
                    path: req.receipt_path,
                    content: Some("0.8.5\n".into()),
                })
                .unwrap()
            } else {
                serde_json::to_string(&af_runner::PackageReceiptReadResult {
                    found: false,
                    path: None,
                    content: None,
                })
                .unwrap()
            };
            let body = serde_json::json!({
                "success": true,
                "output": payload,
                "error": "",
            })
            .to_string();
            (200, body)
        })
        .await;
        env::set_var("AETHERFLOW_RUNNER_SOCK", &sock_path);

        // Create independent runtime evidence + lockfile so strict probe certifies receipt-only fallback.
        fs::create_dir_all(fixture.root.join("usr/local/bin")).unwrap();
        let bin_path = fixture.root.join("usr/local/bin/notifiarr");
        fs::write(&bin_path, "#!/bin/sh\necho 0.8.5\n").unwrap();
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).unwrap();
        fixture.install("notifiarr");

        let pkg = Package {
            name: "notifiarr".into(),
            lock_file: "/install/.notifiarr.lock".into(),
            version_command: vec!["cat".into(), "/var/lib/notifiarr/.af-version".into()],
            ..Default::default()
        };

        let events = std::sync::Arc::new(RecordedEvents::default());
        let version = read_af_version_receipt_with_runner_fallback(&pkg)
            .with_subscriber(LevelCaptureSubscriber(std::sync::Arc::clone(&events)))
            .await;

        assert_eq!(version.as_deref(), Some("0.8.5"));
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            received.lock().unwrap().as_slice(),
            &[(
                "notifiarr".to_string(),
                Some("/var/lib/notifiarr/.af-version".to_string())
            )]
        );
        assert_eq!(
            events.count_at(tracing::Level::WARN),
            0,
            "expected permission denial with working runner fallback must not log WARN"
        );
        assert_eq!(
            events.count_at(tracing::Level::DEBUG),
            1,
            "expected permission denial should be logged once at DEBUG"
        );

        let strict = probe_installed_package_version_strict(&pkg).await.unwrap();
        assert_eq!(strict, "0.8.5");

        let _ = stop_tx.send(());
        let _ = server.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_fast_path_skips_runner_and_symlink_and_absent_log_correctly() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use tracing::instrument::WithSubscriber;

        if !isolated(
            "workers::package_updates::installed::installed_probe_tests::direct_fast_path_skips_runner_and_symlink_and_absent_log_correctly",
        ) {
            return;
        }
        if unsafe { libc::geteuid() == 0 } {
            return;
        }

        let fixture = Fixture::new();
        let sock_path = fixture.root.join("r.sock");
        let (hits, stop_tx, server) = spawn_mock_receipt_runner(&sock_path, |req| {
            if req.package_id == "recyclarr" {
                let body = serde_json::json!({
                    "success": false,
                    "output": "",
                    "error": "Receipt path is a symlink or non-regular file",
                })
                .to_string();
                return (422, body);
            }
            let payload = serde_json::to_string(&af_runner::PackageReceiptReadResult {
                found: false,
                path: None,
                content: None,
            })
            .unwrap();
            let body = serde_json::json!({
                "success": true,
                "output": payload,
                "error": "",
            })
            .to_string();
            (200, body)
        })
        .await;
        env::set_var("AETHERFLOW_RUNNER_SOCK", &sock_path);

        // Case 1: Readable receipt uses direct fast path without touching runner.
        let opt_fast = fixture.root.join("opt/fastpkg");
        fs::create_dir_all(&opt_fast).unwrap();
        fs::write(opt_fast.join(".af-version"), "3.1.4\n").unwrap();
        let fast_pkg = Package {
            name: "fastpkg".into(),
            ..Default::default()
        };
        let fast_ver = read_af_version_receipt_with_runner_fallback(&fast_pkg).await;
        assert_eq!(fast_ver.as_deref(), Some("3.1.4"));
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "direct readable receipt must not invoke runner IPC"
        );

        // Case 2: Direct symlink receipt is rejected with WARN and never delegated to runner.
        let opt_sym = fixture.root.join("opt/sympkg");
        fs::create_dir_all(&opt_sym).unwrap();
        let target = fixture.root.join("target.txt");
        fs::write(&target, "9.9.9\n").unwrap();
        symlink(&target, opt_sym.join(".af-version")).unwrap();
        let sym_pkg = Package {
            name: "sympkg".into(),
            ..Default::default()
        };
        let sym_events = std::sync::Arc::new(RecordedEvents::default());
        let sym_ver = read_af_version_receipt_with_runner_fallback(&sym_pkg)
            .with_subscriber(LevelCaptureSubscriber(std::sync::Arc::clone(&sym_events)))
            .await;
        assert_eq!(sym_ver, None);
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "direct symlink rejection must not fall back to runner"
        );
        assert_eq!(sym_events.count_at(tracing::Level::WARN), 1);

        // Case 3: Private dir with absent receipt via runner logs DEBUG once and ZERO WARNs.
        let priv_absent = fixture.root.join("var/lib/unpackerr");
        fs::create_dir_all(&priv_absent).unwrap();
        fs::set_permissions(&priv_absent, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore_absent = RestoreModeGuard(priv_absent.clone(), 0o700);
        let absent_pkg = Package {
            name: "unpackerr".into(),
            ..Default::default()
        };
        let absent_events = std::sync::Arc::new(RecordedEvents::default());
        let absent_ver = read_af_version_receipt_with_runner_fallback(&absent_pkg)
            .with_subscriber(LevelCaptureSubscriber(std::sync::Arc::clone(
                &absent_events,
            )))
            .await;
        assert_eq!(absent_ver, None);
        assert_eq!(absent_events.count_at(tracing::Level::WARN), 0);
        assert_eq!(absent_events.count_at(tracing::Level::DEBUG), 1);

        // Case 4: Private dir where runner rejects symlink receipt emits WARN.
        let priv_sym = fixture.root.join("var/lib/recyclarr");
        fs::create_dir_all(&priv_sym).unwrap();
        fs::set_permissions(&priv_sym, fs::Permissions::from_mode(0o000)).unwrap();
        let _restore_sym = RestoreModeGuard(priv_sym.clone(), 0o700);
        let runner_sym_pkg = Package {
            name: "recyclarr".into(),
            ..Default::default()
        };
        let runner_sym_events = std::sync::Arc::new(RecordedEvents::default());
        let runner_sym_ver = read_af_version_receipt_with_runner_fallback(&runner_sym_pkg)
            .with_subscriber(LevelCaptureSubscriber(std::sync::Arc::clone(
                &runner_sym_events,
            )))
            .await;
        assert_eq!(runner_sym_ver, None);
        assert!(
            runner_sym_events.count_at(tracing::Level::WARN) >= 1,
            "unsafe receipt rejected by runner must emit WARN"
        );

        let _ = stop_tx.send(());
        let _ = server.await;

        // Case 5: Private dir when runner fallback is unavailable warns once and returns None.
        env::set_var("AETHERFLOW_RUNNER_SOCK", fixture.root.join("missing.sock"));
        let down_events = std::sync::Arc::new(RecordedEvents::default());
        let down_ver = read_af_version_receipt_with_runner_fallback(&absent_pkg)
            .with_subscriber(LevelCaptureSubscriber(std::sync::Arc::clone(&down_events)))
            .await;
        assert_eq!(down_ver, None);
        assert_eq!(
            down_events.count_at(tracing::Level::DEBUG),
            1,
            "permission denial should be logged once at DEBUG"
        );
        assert_eq!(
            down_events.count_at(tracing::Level::WARN),
            1,
            "unavailable runner fallback should emit a single WARN"
        );
    }

    #[test]
    fn candidate_receipt_paths_cover_all_34_nightly_apps() {
        let expected: &[(&str, &str)] = &[
            ("adguardhome", "/opt/AdGuardHome/.af-version"),
            ("bazarr", "/opt/bazarr/.af-version"),
            ("calibreweb", "/opt/calibre-web/.af-version"),
            ("dispatcharr", "/opt/dispatcharr/.af-version"),
            ("duplicati", "/var/lib/duplicati/.af-version"),
            ("emby", "/opt/emby-server/.af-version"),
            ("flood", "/var/lib/flood/.af-version"),
            ("gitea", "/var/lib/gitea/.af-version"),
            ("grafana", "/var/lib/grafana/.af-version"),
            ("homeassistant", "/srv/homeassistant/.af-version"),
            ("jellyfin", "/var/lib/jellyfin/.af-version"),
            ("jellyseerr", "/opt/jellyseerr/.af-version"),
            ("kasmvnc", "/var/lib/kasmvnc/.af-version"),
            ("lidarr", "/opt/Lidarr/.af-version"),
            ("maintainerr", "/opt/maintainerr/.af-version"),
            ("mchub", "/opt/mchub/.af-version"),
            ("netdata", "/etc/netdata/.af-version"),
            ("nextcloud", "/var/www/nextcloud/.af-version"),
            ("notifiarr", "/etc/notifiarr/.af-version"),
            ("nzbget", "/opt/nzbget/.af-version"),
            ("ombi", "/opt/Ombi/.af-version"),
            ("paperless-ngx", "/opt/paperless/.af-version"),
            ("prometheus", "/etc/prometheus/.af-version"),
            ("prowlarr", "/opt/Prowlarr/.af-version"),
            ("pyload", "/opt/pyload/.af-version"),
            ("qui", "/var/lib/qui/.af-version"),
            ("radarr", "/opt/Radarr/.af-version"),
            ("sabnzbd", "/opt/SABnzbd/.af-version"),
            ("sonarr", "/opt/Sonarr/.af-version"),
            ("tailscale", "/var/lib/tailscale/.af-version"),
            ("tautulli", "/opt/Tautulli/.af-version"),
            ("thelounge", "/var/lib/thelounge/.af-version"),
            ("uptimekuma", "/opt/uptime-kuma/.af-version"),
            ("vaultwarden", "/opt/vaultwarden/.af-version"),
        ];
        assert_eq!(expected.len(), 34);
        for (app, expected_receipt) in expected {
            let pkg = Package {
                name: (*app).to_string(),
                ..Default::default()
            };
            let candidates = candidate_af_version_receipt_paths(&pkg);
            assert!(
                candidates
                    .iter()
                    .any(|c| c.logical_path == *expected_receipt),
                "candidate_af_version_receipt_paths({app}) missing {expected_receipt}; got {:?}",
                candidates
                    .iter()
                    .map(|c| c.logical_path.as_str())
                    .collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn probe_live_git_version_checks_calibreweb_and_tautulli_custom_paths() {
        if !isolated(
            "workers::package_updates::installed::installed_probe_tests::probe_live_git_version_checks_calibreweb_and_tautulli_custom_paths",
        ) {
            return;
        }
        let fixture = Fixture::new();
        let sha_cw = "1111111111111111111111111111111111111111";
        let sha_tt = "2222222222222222222222222222222222222222";

        fs::create_dir_all(fixture.root.join("opt/calibre-web/.git/refs/heads")).unwrap();
        fs::write(
            fixture.root.join("opt/calibre-web/.git/HEAD"),
            "ref: refs/heads/master\n",
        )
        .unwrap();
        fs::write(
            fixture.root.join("opt/calibre-web/.git/refs/heads/master"),
            format!("{sha_cw}\n"),
        )
        .unwrap();

        fs::create_dir_all(fixture.root.join("opt/Tautulli/.git/refs/heads")).unwrap();
        fs::write(
            fixture.root.join("opt/Tautulli/.git/HEAD"),
            "ref: refs/heads/nightly\n",
        )
        .unwrap();
        fs::write(
            fixture.root.join("opt/Tautulli/.git/refs/heads/nightly"),
            format!("{sha_tt}\n"),
        )
        .unwrap();

        let cw_pkg = Package {
            name: "calibreweb".into(),
            update_source: "git".into(),
            ..Default::default()
        };
        let tt_pkg = Package {
            name: "tautulli".into(),
            update_source: "git".into(),
            ..Default::default()
        };

        assert_eq!(
            probe_live_git_version(&cw_pkg, Duration::from_secs(5))
                .await
                .unwrap()
                .unwrap(),
            sha_cw
        );
        assert_eq!(
            probe_live_git_version(&tt_pkg, Duration::from_secs(5))
                .await
                .unwrap()
                .unwrap(),
            sha_tt
        );
    }

    #[tokio::test]
    async fn strict_installed_probe_prefers_nightly_receipt_for_gitea_and_notifiarr() {
        if !isolated(
            "workers::package_updates::installed::installed_probe_tests::strict_installed_probe_prefers_nightly_receipt_for_gitea_and_notifiarr",
        ) {
            return;
        }
        let fixture = Fixture::new();

        // 1. Notifiarr nightly: binary prints 0.10.2-3770, receipt has 0.10.2~3770 -> returns 0.10.2~3770
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let notif_bin = fixture.root.join("usr/local/bin/notifiarr");
            fs::create_dir_all(notif_bin.parent().unwrap()).unwrap();
            fs::write(&notif_bin, "#!/bin/sh\necho 'notifiarr 0.10.2-3770'\n").unwrap();
            fs::set_permissions(&notif_bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::create_dir_all(fixture.root.join("etc/notifiarr")).unwrap();
            fs::write(
                fixture.root.join("etc/notifiarr/.af-version"),
                "0.10.2~3770\n",
            )
            .unwrap();

            let notifiarr_pkg = Package {
                name: "notifiarr".into(),
                update_source: "apt_remote".into(),
                update_package: "notifiarr".into(),
                update_channel: "nightly".into(),
                installed_channel: "nightly".into(),
                version_command: vec!["/usr/local/bin/notifiarr".into(), "-v".into()],
                active_channel_spec: Some(af_models::PackageChannelSpec {
                    label: "Nightly".into(),
                    update_source: "apt_remote".into(),
                    version_scheme: "debian".into(),
                    comparable_with_stable: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let probed = probe_installed_package_version_strict(&notifiarr_pkg)
                .await
                .expect("notifiarr nightly probe should succeed");
            assert_eq!(probed, "0.10.2~3770");

            // 2. Gitea nightly: binary prints 29.0.0+dev-644-g16dd9ee2a2, receipt has 40-hex SHA
            let gitea_sha = "16dd9ee2a243503cec801788c0b041fddb0161d2";
            let gitea_bin = fixture.root.join("usr/local/bin/gitea");
            fs::write(
                &gitea_bin,
                "#!/bin/sh\necho 'Gitea version 29.0.0+dev-644-g16dd9ee2a2'\n",
            )
            .unwrap();
            fs::set_permissions(&gitea_bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::create_dir_all(fixture.root.join("var/lib/gitea")).unwrap();
            fs::write(
                fixture.root.join("var/lib/gitea/.af-version"),
                format!("{gitea_sha}\n"),
            )
            .unwrap();

            let gitea_pkg = Package {
                name: "gitea".into(),
                update_source: "gitea_nightly".into(),
                update_channel: "nightly".into(),
                installed_channel: "nightly".into(),
                version_command: vec!["/usr/local/bin/gitea".into(), "--version".into()],
                active_channel_spec: Some(af_models::PackageChannelSpec {
                    label: "Nightly".into(),
                    update_source: "gitea_nightly".into(),
                    version_scheme: "commit".into(),
                    comparable_with_stable: false,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let gitea_probed = probe_installed_package_version_strict(&gitea_pkg)
                .await
                .expect("gitea nightly probe should succeed");
            assert_eq!(gitea_probed, gitea_sha);
        }
    }
}
