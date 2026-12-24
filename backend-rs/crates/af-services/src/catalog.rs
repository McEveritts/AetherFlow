use super::*;
use std::sync::Arc;
use std::time::SystemTime;

// Shared with health recovery and API controls. Cross-process exclusion lives
// in the runner's maintenance lock, since an API mutex cannot survive restart.
pub static PACKAGE_LIFECYCLE_MUTEX: Lazy<tokio::sync::Mutex<()>> =
    Lazy::new(|| tokio::sync::Mutex::new(()));

/// Maps a Services card name, catalog id, primary unit, or companion unit to
/// the catalog package that owns it.
pub fn resolve_owning_package_id(target: &str) -> Option<String> {
    let clean = target
        .trim()
        .trim_end_matches(".service")
        .to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    let catalog = shared_package_catalog().ok()?;
    let unit_matches = |unit: &str| {
        let unit = unit.trim().trim_end_matches(".service");
        !unit.is_empty() && unit.eq_ignore_ascii_case(&clean)
    };
    if let Some(pkg) = catalog.iter().find(|p| {
        p.name.eq_ignore_ascii_case(&clean)
            || p.label.eq_ignore_ascii_case(target.trim())
            || (p.service_name != "apache2" && unit_matches(&p.service_name))
            || p.sandbox_service_ids.iter().any(|unit| unit_matches(unit))
    }) {
        return Some(pkg.name.clone());
    }
    let canonical = resolve_canonical_service_id(&clean);
    catalog
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(&canonical))
        .map(|p| p.name.clone())
}

pub const CORE_SERVICE_IDS: [&str; 4] = [
    "aetherflow-api",
    "aetherflow-runner",
    "aetherflow-frontend",
    "apache2",
];

pub(crate) const INVENTORY_CORE_UNITS: [(&str, &str); 3] = [
    ("aetherflow-api", "AetherFlow API"),
    ("aetherflow-runner", "AetherFlow Runner"),
    ("apache2", "Apache2 Web Server"),
];

/// Validates a Services control request and returns the exact control target.
///
/// A card may only control its own logical service, primary unit, or catalog
/// companion units. This prevents the administrative control endpoint from
/// being used as a generic root `systemctl` proxy for unrelated host units.
pub fn authorize_service_control_target(
    card: &str,
    process: &str,
    managed_by: &str,
) -> Result<String, String> {
    let card_clean = card.trim();
    let process_clean = process.trim();
    let target = if process_clean.is_empty() {
        card_clean
    } else {
        process_clean
    };
    let norm = |value: &str| {
        value
            .trim()
            .trim_end_matches(".service")
            .to_ascii_lowercase()
    };
    let card_canonical = resolve_canonical_service_id(card_clean);
    if CORE_SERVICE_IDS.contains(&card_canonical.as_str()) {
        if managed_by == "pm2" {
            return Err("Core services require systemd controls".into());
        }
        if norm(target) == card_canonical || resolve_canonical_service_id(target) == card_canonical
        {
            return Ok(card_canonical);
        }
        return Err(format!("{} is not a component of {}", target, card_clean));
    }
    let Some(owner) = resolve_owning_package_id(card_clean) else {
        return Err(format!(
            "{} is not a managed AetherFlow service",
            card_clean
        ));
    };
    let catalog = shared_package_catalog().ok();
    let pkg = catalog
        .as_ref()
        .and_then(|catalog| catalog.iter().find(|p| p.name == owner))
        .ok_or_else(|| format!("{} is not a managed AetherFlow service", card_clean))?;
    if (managed_by == "pm2" && pkg.service_type != "pm2")
        || (pkg.service_type == "pm2" && !matches!(managed_by, "" | "pm2"))
    {
        return Err(format!(
            "Service manager does not match the catalog for {}",
            card_clean
        ));
    }
    let mut allowed: Vec<String> = vec![norm(&pkg.name)];
    if !pkg.service_name.trim().is_empty() {
        allowed.push(norm(&pkg.service_name));
    }
    if managed_by.trim().eq_ignore_ascii_case("pm2") {
        if allowed.contains(&norm(target)) {
            return Ok(target.to_string());
        }
        return Err(format!("{} is not a component of {}", target, card_clean));
    }
    allowed.extend(resolve_service_units(&pkg.name).iter().map(|u| norm(u)));
    allowed.extend(pkg.sandbox_service_ids.iter().map(|u| norm(u)));
    // Shared-vhost packages are hosted by Apache; only the Apache card may
    // control the shared daemon.
    allowed.retain(|unit| unit != "apache2");
    if allowed.contains(&norm(target)) {
        Ok(target.to_string())
    } else {
        Err(format!("{} is not a component of {}", target, card_clean))
    }
}

pub(crate) fn read_catalog_file(path: &Path) -> anyhow::Result<String> {
    af_runner::open_and_read_regular_config(path)
        .map_err(|error| anyhow::anyhow!("cannot read catalog {}: {error}", path.display()))
}

pub(crate) fn config_search_candidates(filename: &str) -> Vec<PathBuf> {
    af_runner::canonical_config_candidates(filename)
}

pub(crate) fn load_config_file_or_embedded(
    env_var: &str,
    filename: &str,
    embedded: &str,
) -> anyhow::Result<String> {
    if let Ok(explicit) = env::var(env_var) {
        if !explicit.trim().is_empty() {
            return read_catalog_file(Path::new(explicit.trim()));
        }
    }
    for c in config_search_candidates(filename) {
        match af_runner::open_and_read_regular_config(&c) {
            Ok(contents) => return Ok(contents),
            Err(error) if af_runner::is_missing_config_candidate(&error) => continue,
            Err(error) => {
                return Err(anyhow::anyhow!(
                    "cannot read catalog {}: {error}",
                    c.display()
                ))
            }
        }
    }
    Ok(embedded.to_string())
}

/// Minimum age of a config file's last change before its parse may be reused.
/// Kernel timestamps advance in ticks, so a rewrite inside the tick of the
/// previous one can leave every timestamp unchanged.
const CATALOG_SETTLE_AGE: Duration = Duration::from_millis(100);
/// Settle age for filesystems that only store whole-second timestamps.
const CATALOG_SETTLE_AGE_COARSE: Duration = Duration::from_secs(2);

/// `lstat` identity of one component of a config path.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathIdentity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    /// `(len, mtime, mtime_nsec, ctime, ctime_nsec)`, omitted for directories
    /// because sibling files change those.
    content: Option<(u64, i64, i64, i64, i64)>,
}

impl PathIdentity {
    /// Returns the `errno` when the component cannot be inspected, so a missing
    /// candidate that appears (or becomes unreadable) counts as a change.
    fn observe(path: &Path) -> Result<Self, Option<i32>> {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).map_err(|error| error.raw_os_error())?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            content: (!meta.is_dir()).then(|| {
                (
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime(),
                    meta.ctime_nsec(),
                )
            }),
        })
    }

    fn is_settled(&self, now: SystemTime) -> bool {
        let Some((_, _, _, ctime, ctime_nsec)) = self.content else {
            return true;
        };
        let (Ok(secs), Ok(nanos)) = (u64::try_from(ctime), u32::try_from(ctime_nsec)) else {
            return false;
        };
        let required = if nanos == 0 {
            CATALOG_SETTLE_AGE_COARSE
        } else {
            CATALOG_SETTLE_AGE
        };
        now.duration_since(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
            .is_ok_and(|age| age >= required)
    }
}

/// Everything the catalog load depends on: the config paths selected by the
/// environment, and the identity of each path and its ancestors.
struct CatalogFingerprint {
    sources: [Vec<PathBuf>; 2],
    identities: Vec<(PathBuf, Result<PathIdentity, Option<i32>>)>,
}

impl CatalogFingerprint {
    fn current_sources() -> [Vec<PathBuf>; 2] {
        [
            ("AETHERFLOW_PACKAGES_CONFIG", "packages.json"),
            (
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
            ),
        ]
        .map(|(env_var, filename)| match env::var(env_var) {
            Ok(explicit) if !explicit.trim().is_empty() => vec![PathBuf::from(explicit.trim())],
            _ => config_search_candidates(filename),
        })
    }

    fn observe() -> Self {
        let sources = Self::current_sources();
        let mut identities: Vec<(PathBuf, Result<PathIdentity, Option<i32>>)> = Vec::new();
        for source in sources.iter().flatten() {
            let mut components: Vec<&Path> = source
                .ancestors()
                .filter(|path| !path.as_os_str().is_empty())
                .collect();
            components.reverse();
            for component in components {
                let known = identities.iter().find(|(path, _)| path == component);
                let missing = match known {
                    Some((_, identity)) => identity.is_err(),
                    None => {
                        let identity = PathIdentity::observe(component);
                        let missing = identity.is_err();
                        identities.push((component.to_path_buf(), identity));
                        missing
                    }
                };
                if missing {
                    break;
                }
            }
        }
        Self {
            sources,
            identities,
        }
    }

    /// Re-reads the environment and every recorded `lstat`. A symlink swapped
    /// in for a config file or directory changes its identity, so the caller
    /// goes back to `open_and_read_regular_config`, which rejects it.
    fn is_current(&self) -> bool {
        self.sources == Self::current_sources()
            && self
                .identities
                .iter()
                .all(|(path, identity)| PathIdentity::observe(path) == *identity)
    }

    fn is_settled(&self, now: SystemTime) -> bool {
        self.identities
            .iter()
            .filter_map(|(_, identity)| identity.as_ref().ok())
            .all(|identity| identity.is_settled(now))
    }
}

struct CachedCatalog {
    fingerprint: CatalogFingerprint,
    packages: Arc<Vec<Package>>,
}

static CATALOG_CACHE: Lazy<RwLock<Option<Arc<CachedCatalog>>>> = Lazy::new(|| RwLock::new(None));

fn load_shared_package_catalog() -> anyhow::Result<Vec<Package>> {
    let raw_pkgs = load_config_file_or_embedded(
        "AETHERFLOW_PACKAGES_CONFIG",
        "packages.json",
        EMBEDDED_PACKAGES_JSON,
    )?;
    let raw_auto = load_config_file_or_embedded(
        "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
        "package_automation.json",
        EMBEDDED_AUTOMATION_JSON,
    )?;

    let mut pkgs: Vec<Package> = serde_json::from_str(&raw_pkgs)?;
    let auto_map: HashMap<String, PackageAutomation> = serde_json::from_str(&raw_auto)?;

    let mut names = std::collections::HashSet::new();
    for p in &mut pkgs {
        anyhow::ensure!(
            !p.name.trim().is_empty() && names.insert(p.name.to_ascii_lowercase()),
            "catalog contains an empty or duplicate package id: {}",
            p.name
        );
        if let Some(auto) = auto_map.get(&p.name) {
            af_models::merge_package_automation(p, auto);
        }
        p.selected_channel = af_models::UPDATE_CHANNEL_STABLE.to_string();
        p.installed_channel.clear();
    }
    Ok(pkgs)
}

/// The validated catalog with automation merged, before the per-host channel
/// choices in `package_update_channels`. The parse is reused until an input in
/// [`CatalogFingerprint`] changes; failed loads are never cached.
pub(crate) fn shared_package_catalog() -> anyhow::Result<Arc<Vec<Package>>> {
    let cached = CATALOG_CACHE.read().ok().and_then(|cache| cache.clone());
    if let Some(cached) = cached.filter(|cached| cached.fingerprint.is_current()) {
        return Ok(Arc::clone(&cached.packages));
    }
    let observed_at = SystemTime::now();
    let fingerprint = CatalogFingerprint::observe();
    let packages = Arc::new(load_shared_package_catalog()?);
    // Checking again after the read ties the parsed bytes to this fingerprint.
    if fingerprint.is_settled(observed_at) && fingerprint.is_current() {
        if let Ok(mut cache) = CATALOG_CACHE.write() {
            *cache = Some(Arc::new(CachedCatalog {
                fingerprint,
                packages: Arc::clone(&packages),
            }));
        }
    }
    Ok(packages)
}

pub fn get_package_catalog() -> anyhow::Result<Vec<Package>> {
    let mut pkgs = shared_package_catalog()?.as_ref().clone();
    let channel_rows = af_db::list_package_update_channels().unwrap_or_default();
    if channel_rows.is_empty() {
        return Ok(pkgs);
    }
    for p in &mut pkgs {
        let Some(row) = channel_rows.get(&p.name) else {
            continue;
        };
        let has_nightly = p
            .update_channels
            .contains_key(af_models::UPDATE_CHANNEL_NIGHTLY);
        if row.selected_channel == af_models::UPDATE_CHANNEL_NIGHTLY && has_nightly {
            p.selected_channel = af_models::UPDATE_CHANNEL_NIGHTLY.to_string();
        }
        p.installed_channel = match row.installed_channel.as_deref() {
            Some(ch) if ch == af_models::UPDATE_CHANNEL_NIGHTLY && has_nightly => {
                af_models::UPDATE_CHANNEL_NIGHTLY.to_string()
            }
            Some(_) => af_models::UPDATE_CHANNEL_STABLE.to_string(),
            None => String::new(),
        };
    }
    Ok(pkgs)
}

pub fn get_packages() -> anyhow::Result<Vec<Package>> {
    get_packages_with_jobs(&package_job_snapshot()?)
}

pub fn get_packages_with_jobs(jobs: &PackageJobSnapshot) -> anyhow::Result<Vec<Package>> {
    lifecycle_cache::observe(jobs);
    let mut pkgs = get_package_catalog()?;
    populate_package_statuses(&mut pkgs, jobs)?;
    Ok(pkgs)
}

/// [`get_packages`] without launch URLs: job, lock, channel and update state
/// only. Skips the ingress, LAN address and native URL-base lookups.
pub(crate) fn get_packages_core() -> anyhow::Result<Vec<Package>> {
    let jobs = package_job_snapshot()?;
    lifecycle_cache::observe(&jobs);
    let mut pkgs = get_package_catalog()?;
    populate_package_core_statuses(&mut pkgs, &jobs)?;
    Ok(pkgs)
}

pub(crate) fn package_lock_installed(package: &Package) -> anyhow::Result<bool> {
    af_models::inspect_canonical_package_receipt(&package.name, Some(&package.lock_file), None)
        .map_err(anyhow::Error::msg)
}

pub(crate) fn public_app_vhost_enabled(app: &str, domain: &str, tls: bool) -> bool {
    ["", "-le-ssl"].into_iter().any(|suffix| {
        let path = mutators::resolve_config_path(&format!(
            "/etc/apache2/sites-enabled/aetherflow-ext-{app}{suffix}.conf"
        ));
        let Ok(config) = fs::read_to_string(path) else {
            return false;
        };
        // The runner renders an HTTP 503 vhost while the certificate is pending.
        // A certificate file alone also says nothing about what Apache loaded.
        config.split("</VirtualHost>").any(|vhost| {
            let has_directive = |directive: &str, value: &str| {
                vhost.lines().any(|line| {
                    let mut words = line.split_whitespace();
                    words
                        .next()
                        .is_some_and(|word| word.eq_ignore_ascii_case(directive))
                        && words
                            .next()
                            .is_some_and(|word| word.eq_ignore_ascii_case(value))
                })
            };
            has_directive("ServerName", domain)
                && has_directive("SSLEngine", "on") == tls
                && !vhost.contains("TLS certificate provisioning pending")
                && !vhost.contains("RewriteRule ^ https://")
        })
    })
}

pub(crate) fn launch_target(
    app: &str,
    port: i32,
    web_path: &str,
    ingress: Option<&af_models::AppIngressConfig>,
    host: &str,
) -> (Option<String>, Option<String>) {
    let unavailable = || (None, Some(af_models::APP_LAUNCH_SCOPE_UNAVAILABLE.into()));
    let internal = resolve_app_internal_domain(app);
    if !(1..=65535).contains(&port) || !af_models::valid_ingress_hostname(&internal) {
        return unavailable();
    }
    let path = af_models::app_metadata::validate_app_web_path(web_path).unwrap_or_default();
    let enabled_vhost = mutators::resolve_config_path(&format!(
        "/etc/apache2/sites-enabled/aetherflow-app-{app}.conf"
    ));
    if let Some(ingress) = ingress.filter(|ing| {
        ing.external_access_enabled
            && af_models::valid_ingress_hostname(&ing.public_domain)
            && (1..=65535).contains(&ing.listen_port)
            && public_app_vhost_enabled(app, &ing.public_domain, ing.tls_enabled)
    }) {
        let domain = &ingress.public_domain;
        let scheme = if ingress.tls_enabled { "https" } else { "http" };
        return (
            Some(format!("{scheme}://{domain}{path}")),
            Some("public".to_string()),
        );
    }
    if enabled_vhost.is_file() {
        return (
            Some(format!("http://{internal}{path}")),
            Some("internal".to_string()),
        );
    }
    let scheme = service_web_scheme_for_id(app, port);
    if scheme.is_empty() {
        return unavailable();
    }
    let bind = (app == "qbittorrent")
        .then(mutators::qbittorrent_web_bind_address)
        .flatten();
    let scope = if app == "qbittorrent" {
        qbittorrent_bind_scope(bind.as_deref())
    } else {
        service_bind_scope_for_id(app)
    };
    if scope == "loopback" {
        return unavailable();
    }
    let ip = bind
        .as_deref()
        .and_then(|address| address.parse::<std::net::IpAddr>().ok())
        .filter(|address| !address.is_unspecified())
        .or_else(|| host.parse().ok());
    let Some(ip) = ip else {
        return unavailable();
    };
    if ip.is_loopback() || ip.is_unspecified() {
        return unavailable();
    };
    let address = std::net::SocketAddr::new(ip, port as u16);
    (
        Some(format!("{scheme}://{address}{path}")),
        Some("network".to_string()),
    )
}

pub(crate) fn populate_package_core_statuses(
    pkgs: &mut [Package],
    jobs: &PackageJobSnapshot,
) -> anyhow::Result<std::collections::HashSet<String>> {
    let update_map = workers::get_package_update_map();
    let mut installed_packages = std::collections::HashSet::new();

    for p in pkgs {
        let installed = package_lock_installed(p)?;
        if let Some(job) = jobs.active.get(&p.name) {
            p.status = job.status.clone();
        } else if installed {
            p.status = "installed".to_string();
        } else if p.status.eq_ignore_ascii_case("retired") {
            p.status = "retired".to_string();
        } else {
            p.status = "uninstalled".to_string();
        }

        if installed {
            installed_packages.insert(p.name.clone());
            if p.installed_channel.trim().is_empty() {
                p.installed_channel = af_models::UPDATE_CHANNEL_STABLE.to_string();
            }
            if let Some(update) = update_map.get(&p.name) {
                p.installed_version = update.installed_version.clone();
                p.latest_version = update.latest_version.clone();
                p.update_available = update.update_available;
                p.update_checked_at = update.checked_at.clone();
                p.update_url = update.release_url.clone();
                p.update_error = workers::public_update_error(&update.error);
            }
        } else {
            p.installed_channel.clear();
            p.launch_url = None;
            p.launch_scope = Some(af_models::APP_LAUNCH_SCOPE_UNAVAILABLE.into());
        }
    }

    Ok(installed_packages)
}

pub(crate) fn populate_package_statuses(
    pkgs: &mut [Package],
    jobs: &PackageJobSnapshot,
) -> anyhow::Result<()> {
    let installed_packages = populate_package_core_statuses(pkgs, jobs)?;
    let ingress: HashMap<_, _> = af_db::get_all_app_ingress_configs()?
        .into_iter()
        .map(|config| (config.app_name.clone(), config))
        .collect();
    let host = mutators::detect_lan_ip();
    let native_url_base_apps: Vec<String> = pkgs
        .iter()
        .filter(|p| {
            installed_packages.contains(&p.name)
                && af_models::app_metadata::supports_native_url_base(&p.name)
        })
        .map(|p| p.name.clone())
        .collect();
    let native_meta = mutators::collect_native_url_base_meta(&native_url_base_apps);

    for p in pkgs {
        if installed_packages.contains(&p.name) {
            let meta = native_meta.get(&mutators::normalize_app_key_name(&p.name));
            let url_base = meta.map(|m| m.url_base.as_str()).unwrap_or("");
            p.web_path = af_models::app_metadata::effective_app_web_path(url_base, &p.web_path);
            let config = ingress.get(&p.name);
            let port = config
                .map(|ing| ing.listen_port)
                .filter(|port| *port > 0)
                .or_else(|| meta.map(|m| m.configured_port).filter(|port| *port > 0))
                .unwrap_or(p.default_port);
            (p.launch_url, p.launch_scope) =
                launch_target(&p.name, port, &p.web_path, config, &host);
        }
    }

    Ok(())
}

#[cfg(all(test, unix))]
pub(crate) mod cache_tests {
    use super::*;
    use crate::inventory_regressions::Fixture;
    use std::os::unix::fs::symlink;

    const MODULE: &str = "catalog::cache_tests";

    /// [`crate::inventory_regressions::isolated`] for tests that may be ignored
    /// by default, such as benchmarks.
    pub(crate) fn isolated(name: &str) -> bool {
        if env::var("AF_INVENTORY_REGRESSION_CHILD").as_deref() == Ok(name) {
            return true;
        }
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", name, "--include-ignored", "--nocapture"])
            .env("AF_INVENTORY_REGRESSION_CHILD", name)
            .status()
            .unwrap()
            .success());
        false
    }

    /// Waits out the settle age and proves the cache is in use.
    fn warm() {
        std::thread::sleep(CATALOG_SETTLE_AGE * 2);
        let first = shared_package_catalog().unwrap();
        assert!(Arc::ptr_eq(&first, &shared_package_catalog().unwrap()));
    }

    fn write_label(path: &Path, label: &str) {
        let mut package = Fixture::package("fixture", "systemd", "fixture-main");
        package["label"] = label.into();
        fs::write(path, serde_json::json!([package]).to_string()).unwrap();
    }

    fn label() -> String {
        get_package_catalog().unwrap()[0].label.clone()
    }

    #[test]
    fn unchanged_catalog_is_parsed_once_while_channel_rows_stay_live() {
        if !isolated(&format!(
            "{MODULE}::unchanged_catalog_is_parsed_once_while_channel_rows_stay_live"
        )) {
            return;
        }
        let fixture = Fixture::new();
        fs::write(
            &fixture.automation,
            r#"{"fixture":{"update_source":"github","update_repo":"demo/demo","channels":{"nightly":{"label":"Nightly","update_source":"github","update_repo":"demo/demo","version_scheme":"semver","comparable_with_stable":false}}}}"#,
        )
        .unwrap();
        warm();
        let before = shared_package_catalog().unwrap();
        let channels = || {
            let package = get_package_catalog().unwrap().remove(0);
            (package.selected_channel, package.installed_channel)
        };
        assert_eq!(channels(), ("stable".into(), String::new()));
        af_db::set_selected_package_channel("fixture", "nightly", "admin").unwrap();
        assert_eq!(channels(), ("nightly".into(), String::new()));
        af_db::record_installed_package_channel("fixture", "nightly", "admin").unwrap();
        af_db::set_selected_package_channel("fixture", "stable", "admin").unwrap();
        assert_eq!(channels(), ("stable".into(), "nightly".into()));

        // Callers get their own copy.
        get_package_catalog().unwrap()[0].label = "changed".into();
        assert_eq!(label(), "fixture");
        assert!(Arc::ptr_eq(&before, &shared_package_catalog().unwrap()));
    }

    #[test]
    fn every_kind_of_content_change_is_seen_on_the_next_read() {
        if !isolated(&format!(
            "{MODULE}::every_kind_of_content_change_is_seen_on_the_next_read"
        )) {
            return;
        }
        let fixture = Fixture::new();
        write_label(&fixture.catalog, "alpha");
        warm();

        // Same length, and the previous modification time put back.
        let modified = fs::metadata(&fixture.catalog).unwrap().modified().unwrap();
        write_label(&fixture.catalog, "bravo");
        fs::File::options()
            .write(true)
            .open(&fixture.catalog)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(label(), "bravo");

        warm();
        let staged = fixture.root.join("staged.json");
        write_label(&staged, "delta");
        fs::rename(&staged, &fixture.catalog).unwrap();
        assert_eq!(label(), "delta");

        warm();
        fs::write(
            &fixture.automation,
            r#"{"fixture":{"update_source":"apt","update_package":"fixture-two"}}"#,
        )
        .unwrap();
        assert_eq!(
            get_package_catalog().unwrap()[0].update_package,
            "fixture-two"
        );

        warm();
        fs::write(&fixture.catalog, "{corrupt").unwrap();
        assert!(get_package_catalog().is_err());
        fs::remove_file(&fixture.catalog).unwrap();
        assert!(get_package_catalog().is_err());

        // Rewrites faster than the clock tick: none may be missed.
        for round in 0..200 {
            let expected = format!("round-{round:03}");
            write_label(&fixture.catalog, &expected);
            assert_eq!(label(), expected);
        }
    }

    #[test]
    fn a_new_config_path_applies_at_once_and_a_symlink_is_rejected() {
        if !isolated(&format!(
            "{MODULE}::a_new_config_path_applies_at_once_and_a_symlink_is_rejected"
        )) {
            return;
        }
        let fixture = Fixture::new();
        write_label(&fixture.catalog, "alpha");
        warm();
        let other = fixture.root.join("other.json");
        write_label(&other, "other");
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", &other);
        assert_eq!(label(), "other");
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", fixture.root.join("missing"));
        assert!(get_package_catalog().is_err());
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", &fixture.catalog);
        assert_eq!(label(), "alpha");

        // The link's target holds the exact bytes that were cached.
        warm();
        let real = fixture.root.join("real.json");
        fs::rename(&fixture.catalog, &real).unwrap();
        symlink(&real, &fixture.catalog).unwrap();
        assert!(get_package_catalog().is_err());
        fs::remove_file(&fixture.catalog).unwrap();
        fs::rename(&real, &fixture.catalog).unwrap();
        assert_eq!(label(), "alpha");
    }

    /// The catalog load as it was before the cache: read, parse, merge and
    /// overlay on every call.
    fn package_catalog_uncached() -> anyhow::Result<Vec<Package>> {
        let mut pkgs = load_shared_package_catalog()?;
        let channel_rows = af_db::list_package_update_channels().unwrap_or_default();
        assert!(channel_rows.is_empty());
        for p in &mut pkgs {
            p.selected_channel = af_models::UPDATE_CHANNEL_STABLE.to_string();
        }
        Ok(pkgs)
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_2b_package_catalog() {
        if !isolated(&format!("{MODULE}::bench_2b_package_catalog")) {
            return;
        }
        let _fixture = Fixture::new();
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config");
        for (variable, file) in [
            ("AETHERFLOW_PACKAGES_CONFIG", "packages.json"),
            (
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
            ),
        ] {
            env::set_var(variable, config.join(file).canonicalize().unwrap());
        }
        assert_eq!(
            serde_json::to_value(package_catalog_uncached().unwrap()).unwrap(),
            serde_json::to_value(get_package_catalog().unwrap()).unwrap(),
        );
        let time = |load: &dyn Fn() -> usize| {
            let started = Instant::now();
            for _ in 0..100 {
                assert!(load() > 100);
            }
            started.elapsed()
        };
        let before = time(&|| package_catalog_uncached().unwrap().len());
        let after = time(&|| get_package_catalog().unwrap().len());
        let shared = time(&|| shared_package_catalog().unwrap().len());
        println!(
            "bench_2b get_package_catalog() x100: BEFORE {before:?} AFTER {after:?} ratio {:.1}x; without the per-caller copy {shared:?} ratio {:.1}x",
            before.as_secs_f64() / after.as_secs_f64(),
            before.as_secs_f64() / shared.as_secs_f64(),
        );
    }
}
