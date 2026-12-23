use super::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::workers) fn apply_channel_update_decision(
    pkg: &Package,
    update_source: &str,
    selected_channel: &str,
    installed_channel: &str,
    stored_floor: Option<&str>,
    is_installed: bool,
    installed_confirmed: bool,
    latest_fresh: bool,
    has_usable_latest: bool,
    record: &mut PackageUpdateRecord,
) -> FloorChange {
    if !is_installed || !installed_confirmed || !has_usable_latest {
        return FloorChange::Keep;
    }
    if record.installed_version.trim().is_empty()
        || record.installed_version.eq_ignore_ascii_case("unknown")
        || record.latest_version.trim().is_empty()
    {
        return FloorChange::Keep;
    }
    let nightly_spec = pkg.update_channels.get(af_models::UPDATE_CHANNEL_NIGHTLY);
    let channel_switch = af_models::is_channel_switch(installed_channel, selected_channel);
    let same_packaged_release = !channel_switch
        && matches!(update_source, "github" | "github_release")
        && matches!(pkg.name.as_str(), "kasmvnc" | "notifiarr")
        && af_release::lifecycle::package_version_matches_target(
            &pkg.name,
            &record.installed_version,
            &record.latest_version,
        );
    let decision = channel_update_decision(ChannelUpdateInput {
        installed_version: &record.installed_version,
        latest_version: &record.latest_version,
        update_source,
        selected_channel,
        installed_channel,
        nightly: nightly_spec,
        stable_floor: stored_floor,
    });
    record.update_available = !same_packaged_release && decision.update_available;
    if latest_fresh {
        decision.floor
    } else {
        // Never record or mutate a persistent stable_floor from a failed or
        // cached upstream check.
        FloorChange::Keep
    }
}

/// What a package check reads from the database before it probes anything.
#[derive(Default)]
pub(in crate::workers) struct PackageCheckInputs {
    /// `(db_path, lifecycle_epoch)` the check belongs to. Without one, the
    /// result is reported but never stored.
    pub(in crate::workers) lifecycle_snapshot: Option<(String, String)>,
    pub(in crate::workers) previous: Option<PackageUpdateRecord>,
    pub(in crate::workers) stable_floor: Option<String>,
}

impl PackageCheckInputs {
    fn load(package_name: &str) -> Self {
        // Taken first: a change after this point must reject the stored result.
        let lifecycle_snapshot = Some(capture_package_lifecycle_snapshot());
        Self {
            lifecycle_snapshot,
            previous: get_package_update_map().remove(package_name),
            stable_floor: af_db::get_package_update_channel(package_name)
                .ok()
                .flatten()
                .and_then(|row| row.stable_floor),
        }
    }
}

pub(in crate::workers) struct PackageCheckOutcome {
    pub(in crate::workers) record: PackageUpdateRecord,
    pub(in crate::workers) notify: bool,
    /// The package set or a channel changed during the check, so its result was
    /// not stored.
    pub(in crate::workers) superseded: bool,
}

pub(in crate::workers) async fn check_single_package(
    client: &reqwest::Client,
    github_api_base: &str,
    pkg: &Package,
) -> (PackageUpdateRecord, bool) {
    let package_name = pkg.name.clone();
    let inputs = tokio::task::spawn_blocking(move || PackageCheckInputs::load(&package_name))
        .await
        .unwrap_or_default();
    let outcome =
        check_single_package_with(client, github_api_base, pkg, inputs, &HashMap::new()).await;
    (outcome.record, outcome.notify)
}

/// [`check_single_package`] with its database reads and `dpkg` answers supplied
/// by the caller, so one refresh can fetch both once for every package.
pub(in crate::workers) async fn check_single_package_with(
    client: &reqwest::Client,
    github_api_base: &str,
    pkg: &Package,
    inputs: PackageCheckInputs,
    dpkg: &HashMap<String, DpkgEntry>,
) -> PackageCheckOutcome {
    let PackageCheckInputs {
        lifecycle_snapshot,
        previous: prev_record,
        stable_floor: stored_floor,
    } = inputs;
    let is_installed = package_is_installed(pkg);
    let discovery_pkg = af_models::package_for_discovery(pkg);
    let probe_pkg = af_models::package_for_installed_probe(pkg);
    let selected_channel = discovery_pkg.selected_channel.clone();
    let installed_channel = probe_pkg.selected_channel.clone();
    let is_nightly_selected = selected_channel == af_models::UPDATE_CHANNEL_NIGHTLY;
    let is_nightly_installed = installed_channel == af_models::UPDATE_CHANNEL_NIGHTLY;
    let channel_switch =
        is_installed && af_models::is_channel_switch(&installed_channel, &selected_channel);
    let skip_servarr = is_nightly_selected || is_nightly_installed || channel_switch;

    let catalog_key = canonical_update_source_key(github_api_base, &discovery_pkg);

    let native = if is_installed && !skip_servarr {
        super::servarr::Servarr::discover(&discovery_pkg).await
    } else {
        Ok(None)
    };
    let (catalog_source, _) = effective_update_source_and_apt_package(&discovery_pkg);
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
            // An offline instance may track a different branch from the catalog default.
            let native_prefix = format!("servarr:{catalog_key}|");
            let previous = prev_record.as_ref().filter(|r| {
                is_installed && !skip_servarr && r.source_key.starts_with(&native_prefix)
            });
            if native.is_err() || previous.is_some() {
                (
                    detect_installed_version_with(&probe_pkg, dpkg).await,
                    Err(anyhow::anyhow!("App branch unavailable")),
                    previous
                        .map(|r| r.source_key.clone())
                        .unwrap_or(native_prefix),
                    "servarr",
                )
            } else {
                let (installed, latest) = tokio::join!(
                    detect_installed_version_with(&probe_pkg, dpkg),
                    detect_latest_version(client, github_api_base, &discovery_pkg),
                );
                (installed, latest, catalog_key, catalog_source)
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

    let listenarr_arch_unsupported = pkg.name.eq_ignore_ascii_case("listenarr")
        && af_runner::listenarr_release_asset_suffix_for_arch(env::consts::ARCH).is_err();
    if record.latest_version.is_empty()
        && latest_res.is_err()
        && !listenarr_arch_unsupported
        && update_source == "github"
        && !discovery_pkg.update_repo.is_empty()
        && discovery_pkg.active_channel_spec.is_none()
    {
        if let Some((cached_v, cached_u, cached_obs)) = get_cached_github_release_stale_for_channel(
            github_api_base,
            &discovery_pkg.update_repo,
            &discovery_pkg.update_channel,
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

    let is_retired = matches!(
        discovery_pkg.update_source.as_str(),
        "retired" | "legacy" | "pinned"
    ) || pkg.name == "readarr";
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

    let mut floor_change = FloorChange::Keep;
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
                        &discovery_pkg.update_source,
                    );
            } else {
                record.update_available = false;
            }
            record.error = String::new();
        }
    } else {
        let has_usable_latest =
            latest_res.is_ok() || (source_matched && !record.latest_version.trim().is_empty());
        floor_change = apply_channel_update_decision(
            pkg,
            update_source,
            &selected_channel,
            &installed_channel,
            stored_floor.as_deref(),
            is_installed,
            !installed_failed,
            latest_res.is_ok(),
            has_usable_latest,
            &mut record,
        );
    }

    let stored = if let Some((probe_db_path, probe_epoch)) = lifecycle_snapshot {
        let record_for_persist = record.clone();
        tokio::task::spawn_blocking(move || {
            store_package_update_for_epoch(
                &record_for_persist,
                &floor_change,
                &probe_db_path,
                &probe_epoch,
            )
        })
        .await
        .unwrap_or(StoreOutcome::Unavailable)
    } else {
        StoreOutcome::Unavailable
    };
    PackageCheckOutcome {
        record,
        notify: stored == StoreOutcome::Stored { notify: true },
        superseded: stored == StoreOutcome::Superseded,
    }
}

#[cfg(test)]
pub(in crate::workers) fn build_package_update_record(
    pkg_name: &str,
    is_installed: bool,
    installed_res: anyhow::Result<String>,
    latest_res: anyhow::Result<(String, String)>,
    prev_record: Option<&PackageUpdateRecord>,
    checked_at: String,
) -> PackageUpdateRecord {
    build_package_update_record_for_source(
        "https://api.github.com",
        "",
        pkg_name,
        is_installed,
        installed_res,
        latest_res,
        prev_record,
        checked_at,
        "",
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::workers) fn build_package_update_record_for_source(
    github_api_base: &str,
    update_source: &str,
    pkg_name: &str,
    is_installed: bool,
    installed_res: anyhow::Result<String>,
    latest_res: anyhow::Result<(String, String)>,
    prev_record: Option<&PackageUpdateRecord>,
    checked_at: String,
    expected_source_key: &str,
) -> PackageUpdateRecord {
    let mut err_parts = Vec::new();
    let (installed_version, installed_fell_back) = match &installed_res {
        Ok(v) if !v.trim().is_empty() => (v.trim().to_string(), false),
        Ok(_) => {
            let (fallback, fell_back) = resolve_installed_package_version(None, prev_record);
            if is_installed && fell_back {
                tracing::warn!(
                    package = pkg_name,
                    "installed version probe returned empty output"
                );
            }
            (fallback, is_installed && fell_back)
        }
        Err(e) => {
            tracing::warn!(package = pkg_name, error = %e, "installed version observation failed");
            let (fallback, fell_back) = resolve_installed_package_version(None, prev_record);
            (fallback, is_installed && fell_back)
        }
    };

    let resolved_expected_key = if !expected_source_key.trim().is_empty() {
        expected_source_key.trim().to_string()
    } else if let Ok(catalog) = crate::get_package_catalog() {
        if let Some(pkg) = catalog
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(pkg_name))
        {
            let effective = af_models::package_for_discovery(pkg);
            canonical_update_source_key(github_api_base, &effective)
        } else {
            let synth = Package {
                name: pkg_name.to_string(),
                update_source: update_source.to_string(),
                update_repo: pkg_name.to_string(),
                update_package: pkg_name.to_string(),
                ..Default::default()
            };
            canonical_update_source_key(github_api_base, &synth)
        }
    } else {
        let synth = Package {
            name: pkg_name.to_string(),
            update_source: update_source.to_string(),
            update_repo: pkg_name.to_string(),
            update_package: pkg_name.to_string(),
            ..Default::default()
        };
        canonical_update_source_key(github_api_base, &synth)
    };

    let source_matched = prev_record
        .map(|r| {
            !r.source_key.trim().is_empty() && r.source_key.trim() == resolved_expected_key.trim()
        })
        .unwrap_or(false);

    let current_channel = if let Some((_, ch)) = resolved_expected_key.rsplit_once('|') {
        let ch_clean = ch.trim();
        if ((resolved_expected_key.starts_with("github:")
            || resolved_expected_key.starts_with("git"))
            && resolved_expected_key.matches('|').count() < 2)
            || ch_clean.is_empty()
            || ch_clean.contains('/')
        {
            "stable"
        } else {
            ch_clean
        }
    } else {
        "stable"
    };

    let effective_update_source = if !update_source.trim().is_empty() {
        update_source.trim()
    } else if let Some((src, _)) = resolved_expected_key.split_once(':') {
        src.trim()
    } else {
        ""
    };

    let valid_prev_upstream = if source_matched { prev_record } else { None };

    let mut stale_cache_observed_at: Option<String> = None;
    let mut used_prev_latest = false;

    let listenarr_arch_unsupported = pkg_name.eq_ignore_ascii_case("listenarr")
        && af_runner::listenarr_release_asset_suffix_for_arch(env::consts::ARCH).is_err();

    let (latest_version, release_url) = match &latest_res {
        Ok((v, u)) => (v.clone(), u.clone()),
        Err(e) => {
            tracing::warn!(package = pkg_name, error = %e, "latest version observation failed");
            if listenarr_arch_unsupported {
                err_parts.push(
                    "Package 'listenarr' is unsupported on this host architecture; official Listenarrs/Listenarr releases provide Linux x64 assets only",
                );
                (String::new(), String::new())
            } else if effective_update_source == "servarr" {
                // A saved tag or a catalog release cannot confirm the current app branch.
                err_parts.push("Latest version could not be confirmed");
                (String::new(), String::new())
            } else {
                err_parts.push("Latest version could not be confirmed");
                let mut prev_ver = valid_prev_upstream
                    .filter(|r| {
                        !r.latest_version.trim().is_empty()
                            && tag_allowed_by_channel_for_source(
                                &r.latest_version,
                                current_channel,
                                effective_update_source,
                            )
                    })
                    .map(|r| r.latest_version.clone())
                    .unwrap_or_default();
                let mut prev_url = if !prev_ver.is_empty() {
                    valid_prev_upstream
                        .map(|r| r.release_url.clone())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if !prev_ver.is_empty() {
                    used_prev_latest = true;
                } else {
                    if let Ok(pkgs) = crate::get_package_catalog() {
                        if let Some(raw_pkg) = pkgs.iter().find(|p| p.name == pkg_name) {
                            let pkg = af_models::package_for_discovery(raw_pkg);
                            if (pkg.update_source == "github_release"
                                || pkg.update_source == "github")
                                && !pkg.update_repo.is_empty()
                                && pkg.active_channel_spec.is_none()
                            {
                                let ch = if !pkg.update_channel.trim().is_empty() {
                                    &pkg.update_channel
                                } else {
                                    current_channel
                                };
                                if let Some((cached_v, cached_u, cached_obs)) =
                                    get_cached_github_release_stale_for_channel(
                                        github_api_base,
                                        &pkg.update_repo,
                                        ch,
                                    )
                                {
                                    if tag_allowed_by_channel_for_source(
                                        &cached_v,
                                        ch,
                                        &pkg.update_source,
                                    ) {
                                        prev_ver = cached_v;
                                        if prev_url.is_empty() {
                                            prev_url = cached_u;
                                        }
                                        stale_cache_observed_at = Some(cached_obs);
                                    }
                                }
                            }
                            if prev_ver.is_empty() && pkg.name == "threadfin" {
                                let fallback = af_runner::resolve_threadfin_target_version();
                                if !fallback.is_empty() {
                                    prev_ver = fallback.clone();
                                    if prev_url.is_empty() {
                                        prev_url = format!("https://github.com/Threadfin/Threadfin/releases/tag/{fallback}");
                                    }
                                }
                            }
                        }
                    }
                    if prev_ver.is_empty() {
                        if let Some((cached_v, cached_u, cached_obs)) =
                            get_cached_github_release_stale_for_channel(
                                github_api_base,
                                pkg_name,
                                current_channel,
                            )
                        {
                            if tag_allowed_by_channel_for_source(
                                &cached_v,
                                current_channel,
                                effective_update_source,
                            ) {
                                prev_ver = cached_v;
                                if prev_url.is_empty() {
                                    prev_url = cached_u;
                                }
                                stale_cache_observed_at = Some(cached_obs);
                            }
                        }
                    }
                }
                (prev_ver, prev_url)
            }
        }
    };

    if installed_res.is_err()
        || installed_res
            .as_ref()
            .map(|v| v.trim().is_empty())
            .unwrap_or(false)
    {
        if is_installed && installed_fell_back && latest_res.is_ok() {
            err_parts.push("Installed version probe returned no output; retaining last known installed version");
        } else {
            err_parts.insert(0, "Installed version could not be confirmed");
        }
    }

    let same_packaged_release = matches!(effective_update_source, "github" | "github_release")
        && matches!(pkg_name, "kasmvnc" | "notifiarr")
        && af_release::lifecycle::package_version_matches_target(
            pkg_name,
            &installed_version,
            &latest_version,
        );
    let update_available = if !is_installed || same_packaged_release {
        false
    } else if latest_res.is_ok() {
        if installed_res.is_ok()
            && !installed_fell_back
            && !installed_version.is_empty()
            && !installed_version.eq_ignore_ascii_case("unknown")
        {
            is_version_newer_for_source(
                &installed_version,
                &latest_version,
                effective_update_source,
            )
        } else {
            // Installed probe failed/fell back; do not claim a confirmed update against fresh upstream
            false
        }
    } else if used_prev_latest {
        // Upstream latest_res failed, but previous latest_version was retained
        if installed_res.is_ok()
            && !installed_fell_back
            && !installed_version.is_empty()
            && !installed_version.eq_ignore_ascii_case("unknown")
        {
            // Fresh installed observation succeeded: recompute availability against retained latest_version!
            is_version_newer_for_source(
                &installed_version,
                &latest_version,
                effective_update_source,
            )
        } else {
            // Installed probe also failed/fell back: preserve previous availability if channel allowed
            valid_prev_upstream
                .filter(|r| {
                    tag_allowed_by_channel_for_source(
                        &r.latest_version,
                        current_channel,
                        effective_update_source,
                    )
                })
                .map(|record| record.update_available)
                .unwrap_or(false)
        }
    } else {
        false
    };

    let checked_at = if latest_res.is_err() {
        if used_prev_latest {
            valid_prev_upstream
                .map(|p| p.checked_at.clone())
                .unwrap_or_default()
        } else {
            stale_cache_observed_at.unwrap_or_default()
        }
    } else {
        checked_at
    };

    PackageUpdateRecord {
        package_id: pkg_name.to_string(),
        installed: is_installed,
        installed_version,
        latest_version,
        update_available,
        checked_at,
        release_url,
        error: err_parts.join("; "),
        source_key: resolved_expected_key,
    }
}

pub(in crate::workers) async fn update_probe_output(
    command: Command,
    budget: Duration,
) -> anyhow::Result<std::process::Output> {
    // The supervisor retains process-tree ownership through cancellation,
    // deadline/output failure and pipe cleanup; a response timeout is not enough.
    af_runner::bounded_command::output(command, budget, 1024 * 1024)
        .await
        .map_err(Into::into)
}

pub(in crate::workers) fn effective_update_source_and_apt_package(pkg: &Package) -> (&str, &str) {
    if pkg.active_channel_spec.is_none()
        && af_runner::select_package_engine(&pkg.name)
            == af_runner::PackageEngineMode::DeclarativeRust
        && matches!(pkg.name.as_str(), "prometheus" | "netdata" | "mergerfs")
    {
        let apt_pkg = if pkg.update_package.is_empty() {
            pkg.name.as_str()
        } else {
            pkg.update_package.as_str()
        };
        return ("apt", apt_pkg);
    }
    let src = pkg.update_source.as_str();
    if src == "github_release" || src == "github" {
        ("github", pkg.update_package.as_str())
    } else {
        (src, pkg.update_package.as_str())
    }
}

pub(in crate::workers) fn resolve_configured_fs_root() -> Option<PathBuf> {
    for env_key in ["AETHERFLOW_FS_ROOT", "AETHERFLOW_INSTALL_ROOT"] {
        if let Ok(root) = env::var(env_key) {
            let trimmed = root.trim();
            if !trimmed.is_empty() && trimmed != "/" {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    None
}

pub(in crate::workers) fn normalize_live_probe_output(
    pkg: &Package,
    update_source: &str,
    combined: &str,
    stdout_str: &str,
) -> anyhow::Result<String> {
    for line in combined.lines() {
        let trimmed_line = line.trim();
        if let Some(manifest) = parse_component_manifest(trimmed_line) {
            return Ok(normalize_component_manifest(&manifest));
        }
    }

    if update_source == "git" {
        return parse_git_head(stdout_str);
    }

    let version = extract_version(combined, &pkg.version_regex);
    if version.is_empty() {
        anyhow::bail!("unable to parse version output");
    }
    Ok(version)
}

pub(in crate::workers) fn resolve_probe_program(raw_prog: &str, fs_root: Option<&Path>) -> PathBuf {
    if raw_prog.starts_with('/') {
        let resolved = resolve_fs_path(raw_prog);
        if resolved.exists() {
            return resolved;
        }
        if raw_prog == "/usr/local/bin/prometheus" {
            let alt = resolve_fs_path("/usr/bin/prometheus");
            if alt.exists() {
                return alt;
            }
            return resolved;
        }
        return PathBuf::from(raw_prog);
    }
    if let Some(root) = fs_root {
        for rel in [
            "usr/local/sbin",
            "usr/local/bin",
            "usr/sbin",
            "usr/bin",
            "sbin",
            "bin",
        ] {
            let candidate = root.join(rel).join(raw_prog);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from(raw_prog)
}

fn is_valid_dotnet_deps_version(raw: &str) -> bool {
    let trimmed = raw.trim();
    if matches!(
        trimmed,
        "" | "0.0.0" | "0.0.0.0" | "1.0.0" | "1.0.0.0" | "10.0.0" | "10.0.0.0"
    ) {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    (3..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn dotnet_deps_spec(package_name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match package_name.to_ascii_lowercase().as_str() {
        "sonarr" => Some(("/opt/Sonarr/", "/opt/Sonarr/Sonarr.deps.json", "Sonarr")),
        "radarr" => Some(("/opt/Radarr/", "/opt/Radarr/Radarr.deps.json", "Radarr")),
        "lidarr" => Some(("/opt/Lidarr/", "/opt/Lidarr/Lidarr.deps.json", "Lidarr")),
        "prowlarr" => Some((
            "/opt/Prowlarr/",
            "/opt/Prowlarr/Prowlarr.deps.json",
            "Prowlarr",
        )),
        "readarr" => Some(("/opt/Readarr/", "/opt/Readarr/Readarr.deps.json", "Readarr")),
        "whisparr" => Some((
            "/opt/Whisparr/",
            "/opt/Whisparr/Whisparr.deps.json",
            "Whisparr",
        )),
        "jackett" => Some(("/opt/Jackett/", "/opt/Jackett/jackett.deps.json", "jackett")),
        "kavita" => Some(("/opt/Kavita/", "/opt/Kavita/Kavita.deps.json", "Kavita")),
        "ombi" => Some(("/opt/Ombi/", "/opt/Ombi/Ombi.deps.json", "Ombi")),
        _ => None,
    }
}

/// Fast, bounded, `O_NOFOLLOW` `.NET` `.deps.json` version reader for `*arr` and
/// other `.NET` applications. Avoids scanning multi-megabyte DLLs when `.deps.json`
/// contains a non-placeholder assembly/file/project version.
pub(in crate::workers) fn extract_dotnet_deps_json_version(
    package_name: &str,
    version_command: &[String],
    rebase_path: &dyn Fn(&str) -> PathBuf,
) -> Option<String> {
    let (opt_dir, deps_logical_path, assembly_prefix) = dotnet_deps_spec(package_name)?;
    let joined = version_command.join(" ");
    if !joined.contains(opt_dir) || (!joined.contains(".deps.json") && !joined.contains(".dll")) {
        return None;
    }

    let deps_path = rebase_path(deps_logical_path);
    let bytes = af_runner::probe_metadata::read_regular_nofollow(&deps_path, 512 * 1024)
        .ok()
        .flatten()?;
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let expected_prefix = format!("{}/", assembly_prefix.to_ascii_lowercase());
    let expected_dll = format!("{}.dll", assembly_prefix.to_ascii_lowercase());

    // 1. Prefer `targets[*][<App>/*].runtime[<App>.dll].assemblyVersion` / `fileVersion`,
    //    which Servarr builds populate from `<AssemblyVersion>` even when the package key
    //    stays `<App>/1.0.0`.
    if let Some(targets) = parsed.get("targets").and_then(|v| v.as_object()) {
        for tfm_entries in targets.values() {
            let Some(entries) = tfm_entries.as_object() else {
                continue;
            };
            for (pkg_key, pkg_val) in entries {
                if !pkg_key.to_ascii_lowercase().starts_with(&expected_prefix) {
                    continue;
                }
                if let Some(runtime) = pkg_val.get("runtime").and_then(|v| v.as_object()) {
                    for (dll_name, dll_meta) in runtime {
                        let leaf = dll_name.rsplit('/').next().unwrap_or(dll_name);
                        if !leaf.eq_ignore_ascii_case(&expected_dll) {
                            continue;
                        }
                        for field in ["assemblyVersion", "fileVersion"] {
                            if let Some(ver) = dll_meta.get(field).and_then(|v| v.as_str()) {
                                if is_valid_dotnet_deps_version(ver) {
                                    return Some(ver.trim().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback to `libraries["<App>/<version>"]` (used by Jackett and `/p:Version=` builds).
    if let Some(libraries) = parsed.get("libraries").and_then(|v| v.as_object()) {
        for key in libraries.keys() {
            if key.to_ascii_lowercase().starts_with(&expected_prefix) {
                let ver = &key[expected_prefix.len()..];
                if is_valid_dotnet_deps_version(ver) {
                    return Some(ver.trim().to_string());
                }
            }
        }
    }

    None
}

/// Rejects anything `dpkg-query` could read as an option, a glob or a second
/// argument. Catalog names reach a command line only after passing this.
pub(in crate::workers) fn is_valid_debian_package_name(name: &str) -> bool {
    af_runner::SAFE_APT_PKG_NAME.is_match(name)
}

/// The program and leading arguments for `dpkg-query`, honouring a configured
/// filesystem root.
pub(in crate::workers) fn dpkg_query_program(fs_root: Option<&Path>) -> (PathBuf, Vec<String>) {
    let args = fs_root
        .map(|root| root.join("var/lib/dpkg"))
        .filter(|dir| dir.exists())
        .map(|dir| format!("--admindir={}", dir.display()))
        .into_iter()
        .collect();
    (resolve_probe_program("dpkg-query", fs_root), args)
}

pub(in crate::workers) fn dpkg_sandbox_spec(
    fs_root: Option<&Path>,
) -> af_runner::probe_metadata::ProbeSandboxSpec {
    af_runner::probe_metadata::ProbeSandboxSpec {
        drop_to_path_owner: false,
        fs_root: fs_root.map(Path::to_path_buf),
        package_user: None,
    }
}

async fn run_dpkg_query(
    format: &str,
    package_names: &[&str],
    fs_root: Option<&Path>,
    budget: Duration,
) -> anyhow::Result<std::process::Output> {
    let (program, mut args) = dpkg_query_program(fs_root);
    args.push("-W".to_string());
    args.push(format!("-f={format}"));
    args.push("--".to_string());
    args.extend(package_names.iter().map(|name| (*name).to_string()));
    let mut command = Command::new(&program);
    af_runner::probe_metadata::configure_sandboxed_tokio_command(
        &mut command,
        &program,
        &args,
        &dpkg_sandbox_spec(fs_root),
    )
    .map_err(|e| anyhow::anyhow!("probe sandbox validation failed: {}", e))?;
    command.args(&args);
    update_probe_output(command, budget).await
}

/// One package's state as `dpkg` reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workers) struct DpkgEntry {
    pub(in crate::workers) status: String,
    pub(in crate::workers) version: String,
}

impl DpkgEntry {
    /// The version, if `dpkg` holds the package installed. The rules are the
    /// ones the single-package query applies.
    pub(in crate::workers) fn installed_version(&self) -> Option<String> {
        let line = format!("{} {}", self.status, self.version);
        af_release::lifecycle::parse_installed_dpkg_status_version(&line).map(str::to_string)
    }
}

/// Reads `package<TAB>status<TAB>version` lines. Lines in another shape are
/// ignored, and so is a package reported more than once (one per architecture):
/// the single-package query decides those.
fn parse_dpkg_batch(stdout: &str) -> HashMap<String, DpkgEntry> {
    let mut entries = HashMap::new();
    let mut repeated = HashSet::new();
    for line in stdout.lines() {
        let mut fields = line.split('\t');
        let (Some(name), Some(status), Some(version), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let entry = DpkgEntry {
            status: status.to_string(),
            version: version.to_string(),
        };
        if entries.insert(name.to_string(), entry).is_some() {
            repeated.insert(name.to_string());
        }
    }
    entries.retain(|name, _| !repeated.contains(name));
    entries
}

const DPKG_BATCH_SIZE: usize = 128;

/// Asks `dpkg` about many packages with one process per [`DPKG_BATCH_SIZE`]
/// names. A package missing from the result has not been answered: callers
/// must query it alone, which also yields the exact error for that package.
pub(in crate::workers) async fn batch_query_dpkg_versions(
    package_names: &[String],
    fs_root: Option<&Path>,
    budget: Duration,
) -> HashMap<String, DpkgEntry> {
    let names: std::collections::BTreeSet<&str> = package_names
        .iter()
        .map(String::as_str)
        .filter(|name| is_valid_debian_package_name(name))
        .collect();
    let names: Vec<&str> = names.into_iter().collect();
    let deadline = Instant::now() + budget;
    let mut entries = HashMap::new();
    for chunk in names.chunks(DPKG_BATCH_SIZE) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let format = "${Package}\t${db:Status-Status}\t${Version}\n";
        match run_dpkg_query(format, chunk, fs_root, remaining).await {
            // dpkg-query exits 1 when any name is unknown, yet still reports the
            // rest, so the exit status says nothing about the lines it printed.
            Ok(output) => {
                let mut found = parse_dpkg_batch(&String::from_utf8_lossy(&output.stdout));
                found.retain(|name, _| chunk.binary_search(&name.as_str()).is_ok());
                entries.extend(found);
            }
            Err(error) => {
                tracing::debug!(error = %error, "batched dpkg query failed; querying packages individually");
            }
        }
    }
    entries
}

/// The `dpkg` package whose version answers for `pkg`, if its installed version
/// comes from `dpkg` at all.
pub(in crate::workers) fn dpkg_package_for_installed_probe(pkg: &Package) -> Option<&str> {
    let (update_source, apt_package) = if pkg.active_channel_spec.is_some() {
        (pkg.update_source.as_str(), pkg.update_package.as_str())
    } else {
        effective_update_source_and_apt_package(pkg)
    };
    if !matches!(update_source, "apt" | "apt_remote" | "grafana") {
        return None;
    }
    let name = if apt_package.is_empty() {
        pkg.name.as_str()
    } else {
        apt_package
    };
    is_valid_debian_package_name(name).then_some(name)
}

pub async fn run_live_version_command(pkg: &Package, budget: Duration) -> anyhow::Result<String> {
    run_live_version_command_with(pkg, budget, &HashMap::new()).await
}

/// [`run_live_version_command`], answered from `dpkg` when it already holds the
/// package.
pub(in crate::workers) async fn run_live_version_command_with(
    pkg: &Package,
    budget: Duration,
    dpkg: &HashMap<String, DpkgEntry>,
) -> anyhow::Result<String> {
    if let Some(git_res) = probe_live_git_version(pkg, budget).await {
        return git_res;
    }
    let (update_source, apt_package) = effective_update_source_and_apt_package(pkg);
    let fs_root = resolve_configured_fs_root();
    let probe_via_dpkg = update_source == "apt"
        || update_source == "grafana"
        || (update_source == "apt_remote"
            && (pkg.version_command.is_empty()
                || matches!(pkg.name.as_str(), "jellyfin" | "netdata" | "tailscale")));
    if probe_via_dpkg {
        let dpkg_pkg = if apt_package.is_empty() {
            pkg.name.as_str()
        } else {
            apt_package
        };
        if dpkg_pkg.is_empty() {
            anyhow::bail!("no apt package configured for {}", pkg.name);
        }
        if !is_valid_debian_package_name(dpkg_pkg) {
            anyhow::bail!("invalid apt package name configured for {}", pkg.name);
        }
        if let Some(version) = dpkg.get(dpkg_pkg).and_then(DpkgEntry::installed_version) {
            return Ok(version);
        }
        let out = run_dpkg_query(
            "${db:Status-Status} ${Version}\n",
            &[dpkg_pkg],
            fs_root.as_deref(),
            budget,
        )
        .await?;

        if !out.status.success() {
            anyhow::bail!(
                "dpkg-query exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }

        let stdout = String::from_utf8_lossy(&out.stdout);
        let Some(version) = af_release::lifecycle::parse_installed_dpkg_status_version(&stdout)
        else {
            anyhow::bail!(
                "installed apt package '{}' for {} is not in installed dpkg state or returned invalid version (output: '{}')",
                dpkg_pkg,
                pkg.name,
                stdout.trim()
            );
        };
        return Ok(version.to_string());
    }
    if pkg.version_command.is_empty() {
        anyhow::bail!("no version command configured");
    }
    if let Some(deps_ver) =
        extract_dotnet_deps_json_version(&pkg.name, &pkg.version_command, &resolve_fs_path)
    {
        return Ok(deps_ver);
    }
    if let Some(static_res) = af_runner::probe_metadata::extract_static_package_version(
        &pkg.name,
        &pkg.version_command,
        &resolve_fs_path,
    ) {
        let raw = static_res.map_err(|e| anyhow::anyhow!("{}", e))?;
        if update_source == "git" {
            return parse_git_head(&raw);
        }
        let extracted = extract_version(&raw, &pkg.version_regex);
        if !extracted.is_empty() {
            return Ok(extracted);
        }
        let trimmed = raw.trim();
        if !trimmed.is_empty() && pkg.version_regex.is_empty() {
            return Ok(trimmed.to_string());
        }
        anyhow::bail!("unable to parse static version output");
    }

    let mut version_command = pkg.version_command.clone();
    if version_command.len() == 3
        && (version_command[0] == "bash" || version_command[0] == "sh")
        && (version_command[1] == "-lc" || version_command[1] == "-c")
    {
        let script = &version_command[2];
        if script.contains(".af-version") {
            let mut clean = script.as_str();
            if let Some(pos) = clean.rfind("||") {
                let rhs = clean[pos + 2..].trim();
                if rhs.starts_with("cat ") && rhs.contains(".af-version") {
                    clean = clean[..pos].trim();
                }
            }
            if clean.starts_with("if [ -s ")
                && clean.contains(".af-version")
                && clean.contains("; else ")
                && clean.ends_with("; fi")
            {
                if let Some(idx1) = clean.find("; else ") {
                    if let Some(idx2) = clean.rfind("; fi") {
                        if idx1 < idx2 {
                            let mut inner = clean[idx1 + 7..idx2].trim();
                            if inner.starts_with("bash -lc ") {
                                inner = inner[9..].trim().trim_matches('\'').trim_matches('"');
                            }
                            clean = inner;
                        }
                    }
                }
            }
            version_command[2] = clean.to_string();
        }
    }
    let prog = if pkg.name == "rclone" && version_command[0] == "/opt/AetherFlow/apps/rclone/rclone"
    {
        af_runner::probe_metadata::rclone_version_program(fs_root.as_deref())
            .map_err(anyhow::Error::msg)?
    } else {
        resolve_probe_program(&version_command[0], fs_root.as_deref())
    };
    let raw_args: Vec<String> = version_command[1..]
        .iter()
        .map(|arg| {
            if arg.starts_with('/') {
                let rebased = resolve_fs_path(arg);
                if rebased.exists() {
                    return rebased.to_string_lossy().into_owned();
                }
            }
            arg.clone()
        })
        .collect();
    let args = af_runner::probe_metadata::sanitize_probe_shell_args(&prog, &raw_args);
    let mut command = Command::new(&prog);
    let sandbox_spec = af_runner::probe_metadata::ProbeSandboxSpec {
        drop_to_path_owner: false,
        fs_root: fs_root.clone(),
        package_user: None,
    };
    if let Err(e) = af_runner::probe_metadata::configure_sandboxed_tokio_command(
        &mut command,
        &prog,
        &args,
        &sandbox_spec,
    ) {
        if fs_root.is_none() && af_runner::is_runner_available() {
            let raw = af_runner::probe_package_version_via_runner_for_channel(
                &pkg.name,
                &pkg.selected_channel,
            )
            .await?;
            return normalize_live_probe_output(pkg, update_source, &raw, &raw);
        }
        anyhow::bail!("probe sandbox validation failed: {}", e);
    }
    command.args(&args);
    let out = update_probe_output(command, budget).await?;

    if !out.status.success() {
        anyhow::bail!(
            "version command exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let stdout_str = String::from_utf8_lossy(&out.stdout);
    let stderr_str = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{}\n{}", stdout_str, stderr_str);
    normalize_live_probe_output(pkg, update_source, &combined, &stdout_str)
}

pub(in crate::workers) async fn detect_installed_version(pkg: &Package) -> anyhow::Result<String> {
    detect_installed_version_with(pkg, &HashMap::new()).await
}

pub(in crate::workers) async fn detect_installed_version_with(
    pkg: &Package,
    dpkg: &HashMap<String, DpkgEntry>,
) -> anyhow::Result<String> {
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
        return af_runner::verified_package_version_via_runner_for_channel(
            &pkg.name,
            &pkg.selected_channel,
        )
        .await;
    }
    match probe_installed_package_version_strict_with(pkg, dpkg).await {
        Ok(ver) => Ok(ver),
        Err(err)
            if pkg.version_command.is_empty()
                && matches!(pkg.update_source.as_str(), "apt_remote" | "grafana")
                && err
                    .to_string()
                    .contains("no installed version probe configured") =>
        {
            run_live_version_command_with(pkg, Duration::from_secs(10), dpkg).await
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_servarr_branch_cannot_offer_a_previously_confirmed_update() {
        let key = "servarr:github:fixture|repo|stable|develop";
        let previous = PackageUpdateRecord {
            source_key: key.into(),
            installed_version: "1.0.0.1".into(),
            latest_version: "1.0.0.2".into(),
            update_available: true,
            ..Default::default()
        };
        let record = build_package_update_record_for_source(
            "",
            "servarr",
            "lidarr",
            true,
            Ok(previous.installed_version.clone()),
            Err(anyhow::anyhow!("App unavailable")),
            Some(&previous),
            String::new(),
            key,
        );
        assert_eq!(record.installed_version, "1.0.0.1");
        assert!(record.latest_version.is_empty());
        assert!(!record.update_available);
        assert!(!record.error.is_empty());
    }

    #[tokio::test]
    async fn checker_persists_stable_floor_and_honors_channel_selection_in_catalog() {
        use crate::inventory_regressions::{isolated, Fixture};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        if !isolated(
            "workers::package_updates::probe_runner::tests::checker_persists_stable_floor_and_honors_channel_selection_in_catalog",
        ) {
            return;
        }
        let sha = "f7c27c70b94841143443fa97562c27c0376e32b1";
        let fixture = Fixture::new();
        let bin_dir = fixture.root.join("usr/local/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let stable_bin = bin_dir.join("jellyseerr-stable-ver");
        let nightly_bin = bin_dir.join("jellyseerr-nightly-ver");
        std::fs::write(&stable_bin, "#!/bin/sh\necho 1.9.0\n").unwrap();
        std::fs::write(&nightly_bin, format!("#!/bin/sh\necho {sha}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stable_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&nightly_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        fixture.write_packages(&[serde_json::json!({
            "name": "jellyseerr",
            "label": "Jellyseerr",
            "description": "test fixture",
            "lock_file": "/install/.jellyseerr.lock",
            "category": "media",
            "service_type": "systemd",
            "service_name": "jellyseerr"
        })]);
        std::fs::write(
            &fixture.automation,
            serde_json::to_vec(&serde_json::json!({
                "jellyseerr": {
                    "update_source": "github",
                    "update_repo": "fallenbagel/jellyseerr",
                    "version_command": ["/usr/local/bin/jellyseerr-stable-ver"],
                    "channels": {
                        "nightly": {
                            "label": "Nightly (develop branch)",
                            "update_source": "git",
                            "update_repo_url": "https://github.com/fallenbagel/jellyseerr.git",
                            "update_branch": "develop",
                            "version_command": ["/usr/local/bin/jellyseerr-nightly-ver"],
                            "version_scheme": "commit",
                            "comparable_with_stable": false
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        af_db::init_db().unwrap();
        ensure_app_updates_columns();

        // Install jellyseerr lock.
        let lock_path = fixture.root.join("install/.jellyseerr.lock");
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        std::fs::write(&lock_path, "installed\n").unwrap();

        // Record nightly installed, then switch selection back to stable.
        af_db::set_selected_package_channel("jellyseerr", "nightly", "admin").unwrap();
        af_db::record_installed_package_channel("jellyseerr", "nightly", "admin").unwrap();
        af_db::set_selected_package_channel("jellyseerr", "stable", "admin").unwrap();

        // Catalog fill reads selected_channel and installed_channel from package_update_channels.
        let catalog = crate::get_package_catalog().unwrap();
        let jellyseerr = catalog.iter().find(|p| p.name == "jellyseerr").unwrap();
        assert_eq!(jellyseerr.selected_channel, "stable");
        assert_eq!(jellyseerr.installed_channel, "nightly");

        // Probe package uses nightly's version_command; discovery package uses stable GitHub.
        let mut pkg = jellyseerr.clone();
        if let Some(nightly) = pkg.update_channels.get_mut("nightly") {
            nightly.update_source = "github".into();
        }

        // Mock GitHub API returning 2.1.0 first (sets floor), then 2.2.0 (offers update).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for tag in ["v2.1.0", "v2.2.0"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = format!(
                    r#"{{"tag_name":"{tag}","html_url":"https://github.com/fallenbagel/jellyseerr/releases/tag/{tag}"}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = build_github_http_client();
        let base = format!("http://{addr}");

        // First check: observes stable 2.1.0 -> records stable_floor = "2.1.0", update_available = false.
        let (first_rec, first_notify) = check_single_package(&client, &base, &pkg).await;
        assert_eq!(first_rec.installed_version, sha);
        assert_eq!(first_rec.latest_version, "2.1.0");
        assert!(!first_rec.update_available);
        assert!(!first_notify);
        let row = af_db::get_package_update_channel("jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(row.stable_floor.as_deref(), Some("2.1.0"));

        // Clear upstream cache between requests via admin check bypass / cache clear so second hit reaches mock.
        invalidate_package_update_for_channel_change("jellyseerr");
        // Verify invalidation emptied source_key and latest_version in app_updates.
        {
            let conn = af_db::get_read_conn().unwrap();
            let (sk, lv): (String, String) = conn
                .query_row(
                    "SELECT source_key, latest_version FROM app_updates WHERE package_name = 'jellyseerr'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert!(sk.is_empty());
            assert!(lv.is_empty());
        }

        // Second check (using distinct mock query via fresh base or cleared cache):
        // Wait: GitHub cache keys by (base, repo, channel); clear GITHUB_RELEASE_CACHE via another port or
        // test via fresh persist_and_cache_package_update_with_floor_for_epoch + second mock!
        // Let's clear the in-memory GitHub release cache entry for our test repo so second mock hit happens.
        {
            let mut cache = GITHUB_RELEASE_CACHE.lock().unwrap();
            cache.clear();
        }
        let (second_rec, second_notify) = check_single_package(&client, &base, &pkg).await;
        server.await.unwrap();
        assert_eq!(second_rec.latest_version, "2.2.0");
        assert!(second_rec.update_available);
        assert!(second_notify);
        let row_after = af_db::get_package_update_channel("jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(row_after.stable_floor.as_deref(), Some("2.1.0"));
    }
}

#[cfg(all(test, unix))]
mod dpkg_batch_tests {
    use super::*;
    use crate::inventory_regressions::{isolated, Fixture};

    const MODULE: &str = "workers::package_updates::probe_runner::dpkg_batch_tests";

    fn installed(version: &str) -> DpkgEntry {
        DpkgEntry {
            status: "installed".into(),
            version: version.into(),
        }
    }

    fn apt_package(name: &str) -> Package {
        Package {
            name: name.into(),
            update_source: "apt".into(),
            update_package: name.into(),
            ..Default::default()
        }
    }

    /// Installs a `dpkg-query` that logs each call and then runs `body` with
    /// the requested names in `"$@"` and the format in `$format`.
    fn dpkg_shim(fixture: &Fixture, body: &str) {
        fixture.command(
            "dpkg-query",
            &format!(
                "echo \"$*\" >> '{}'\nwhile [ \"$1\" != -- ]; do case \"$1\" in -f=*) format=$1;; esac; shift; done\nshift\n{body}\n",
                fixture.root.join("dpkg-calls").display()
            ),
        );
    }

    fn dpkg_calls(fixture: &Fixture) -> Vec<String> {
        std::fs::read_to_string(fixture.root.join("dpkg-calls"))
            .unwrap_or_default()
            .split("-W ")
            .skip(1)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn batch_output_distinguishes_every_dpkg_state() {
        // A held package keeps the status word `installed`; the hold is a
        // separate field (`db:Status-Want`) that the query does not print.
        let entries = parse_dpkg_batch(
            "plain\tinstalled\t1.2.3-1\n\
             held\tinstalled\t2:4.0~rc1+ds-2\n\
             removed\tconfig-files\t1.0-1\n\
             never\tnot-installed\t\n\
             broken\thalf-configured\t3.0\n\
             odd\tinstalled\tnot a version\n\
             multiarch\tinstalled\t1.0\n\
             multiarch\tinstalled\t1.0\n\
             installed 9.9.9\n\
             too\tmany\tfields\there\n\
             \n",
        );
        let version = |name: &str| entries.get(name).and_then(DpkgEntry::installed_version);
        assert_eq!(version("plain").as_deref(), Some("1.2.3-1"));
        assert_eq!(version("held").as_deref(), Some("2:4.0~rc1+ds-2"));
        for name in ["removed", "never", "broken", "odd"] {
            assert!(entries.contains_key(name), "{name} was reported");
            assert_eq!(version(name), None, "{name} is not installed");
        }
        assert!(!entries.contains_key("multiarch"), "ambiguous");
        assert_eq!(entries.len(), 6);
    }

    #[tokio::test]
    async fn batch_uses_partial_output_from_a_failing_query_and_skips_invalid_names() {
        if !isolated(&format!(
            "{MODULE}::batch_uses_partial_output_from_a_failing_query_and_skips_invalid_names"
        )) {
            return;
        }
        let fixture = Fixture::new();
        dpkg_shim(
            &fixture,
            "for name; do case $name in absent) ;; *) printf '%s\\tinstalled\\t1.0-1\\n' \"$name\";; esac; done\nprintf 'unrequested\\tinstalled\\t6.6\\n'\necho 'no packages found matching absent' >&2; exit 1",
        );
        let names = [
            "alpha",
            "absent",
            "bravo",
            "alpha",
            "--showformat=x",
            "-W",
            "../evil",
            ";id",
            "two words",
            "",
        ]
        .map(String::from);
        let entries =
            batch_query_dpkg_versions(&names, Some(&fixture.root), Duration::from_secs(5)).await;
        assert_eq!(
            entries,
            HashMap::from([
                ("alpha".to_string(), installed("1.0-1")),
                ("bravo".to_string(), installed("1.0-1")),
            ])
        );
        let calls = dpkg_calls(&fixture);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].trim_end().ends_with("-- absent alpha bravo"),
            "{calls:?}"
        );

        // 300 names fit in three processes, and an answered package needs none.
        let many: Vec<String> = (0..300).map(|n| format!("pkg{n}")).collect();
        let entries =
            batch_query_dpkg_versions(&many, Some(&fixture.root), Duration::from_secs(10)).await;
        assert_eq!(entries.len(), 300);
        assert_eq!(dpkg_calls(&fixture).len(), 4);
        let version =
            run_live_version_command_with(&apt_package("pkg7"), Duration::from_secs(5), &entries)
                .await
                .unwrap();
        assert_eq!(version, "1.0-1");
        assert_eq!(dpkg_calls(&fixture).len(), 4);
    }

    #[tokio::test]
    async fn unanswered_packages_fall_back_to_their_own_query() {
        if !isolated(&format!(
            "{MODULE}::unanswered_packages_fall_back_to_their_own_query"
        )) {
            return;
        }
        let fixture = Fixture::new();
        let budget = Duration::from_secs(5);
        let names = ["demo".to_string()];

        // Ignores the requested format.
        dpkg_shim(&fixture, "echo 'installed 1.2.3-1'");
        let entries = batch_query_dpkg_versions(&names, Some(&fixture.root), budget).await;
        assert!(entries.is_empty(), "{entries:?}");
        let version = run_live_version_command_with(&apt_package("demo"), budget, &entries)
            .await
            .unwrap();
        assert_eq!(version, "1.2.3-1");

        // Reports a removed package: the error is the single query's own.
        dpkg_shim(
            &fixture,
            "case \"$format\" in *Package*) printf 'demo\\tconfig-files\\t1.0\\n';; *) echo 'config-files 1.0';; esac",
        );
        let entries = batch_query_dpkg_versions(&names, Some(&fixture.root), budget).await;
        assert_eq!(entries["demo"].installed_version(), None);
        let batched = run_live_version_command_with(&apt_package("demo"), budget, &entries)
            .await
            .unwrap_err();
        let single = run_live_version_command(&apt_package("demo"), budget)
            .await
            .unwrap_err();
        assert_eq!(batched.to_string(), single.to_string());
        assert!(single.to_string().contains("not in installed dpkg state"));

        // Never answers: the batch gives up within its budget.
        dpkg_shim(&fixture, "exec sleep 30");
        let started = Instant::now();
        let entries =
            batch_query_dpkg_versions(&names, Some(&fixture.root), Duration::from_millis(200))
                .await;
        assert!(entries.is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));

        let hostile = Package {
            update_package: "--showformat=x".into(),
            ..apt_package("demo")
        };
        let calls = dpkg_calls(&fixture).len();
        assert!(run_live_version_command(&hostile, budget).await.is_err());
        assert_eq!(dpkg_calls(&fixture).len(), calls);
    }

    #[tokio::test]
    #[ignore = "benchmark"]
    async fn bench_2b_dpkg_batch() {
        if !crate::catalog::cache_tests::isolated(&format!("{MODULE}::bench_2b_dpkg_batch")) {
            return;
        }
        let fixture = Fixture::new();
        dpkg_shim(
            &fixture,
            "case \"$format\" in *Package*) for name; do printf '%s\\tinstalled\\t1.0-1\\n' \"$name\"; done;; *) echo 'installed 1.0-1';; esac",
        );
        let names: Vec<String> = (0..40).map(|n| format!("bench-pkg{n}")).collect();
        let budget = Duration::from_secs(10);

        let started = Instant::now();
        for name in &names {
            let version = run_live_version_command(&apt_package(name), budget).await;
            assert_eq!(version.unwrap(), "1.0-1");
        }
        let before = started.elapsed();

        let started = Instant::now();
        let entries = batch_query_dpkg_versions(&names, Some(&fixture.root), budget).await;
        for name in &names {
            let version = run_live_version_command_with(&apt_package(name), budget, &entries).await;
            assert_eq!(version.unwrap(), "1.0-1");
        }
        let after = started.elapsed();
        assert_eq!(dpkg_calls(&fixture).len(), 41);
        println!(
            "bench_2b dpkg versions of 40 packages: BEFORE {before:?} AFTER {after:?} ratio {:.1}x",
            before.as_secs_f64() / after.as_secs_f64()
        );
    }
}
