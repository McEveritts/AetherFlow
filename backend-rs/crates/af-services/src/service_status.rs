use super::*;
use chrono::{NaiveDate, NaiveTime};
use std::borrow::Cow;

// ─────────────────────────────────────────────────────────────────────────────
// Service Manager
// ─────────────────────────────────────────────────────────────────────────────

pub(crate) fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ServiceStatusItem {
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub id: String,
    pub status: String,
    pub uptime: String,
    pub version: String,
    pub managed_by: String,
    pub process: String,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub default_port: i32,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub active_port: i32,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub api_key: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub internal_domain: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub public_domain: String,
    #[serde(default)]
    pub external_access_enabled: bool,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub web_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_scope: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub web_scheme: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub bind_scope: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub control_scope: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub components: Vec<ServiceComponentStatus>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub units: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub installed_version: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub latest_version: String,
    #[serde(skip_serializing_if = "is_false", default)]
    pub update_available: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_checked_at: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_error: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub job_status: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub job_id: String,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub progress: i32,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub log_line: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub started_at: String,
    /// Terminal result of the most recent lifecycle job (authenticated view).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_job: Option<PackageJobOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ServiceComponentStatus {
    pub unit: String,
    pub role: String,
    pub status: String,
    pub configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceComponentPolicy {
    pub unit: String,
    pub role: &'static str,
    pub configured: bool,
}

pub(crate) type ServiceInfoCacheEntry = ((String, String, String), Instant);
pub(crate) type Pm2ServicesCacheState =
    (Option<HashMap<String, (String, String)>>, Option<Instant>);

pub(crate) static SERVICE_INFO_CACHE: Lazy<RwLock<HashMap<String, ServiceInfoCacheEntry>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

pub(crate) static PM2_SERVICES_CACHE: Lazy<RwLock<Pm2ServicesCacheState>> =
    Lazy::new(|| RwLock::new((None, None)));

pub(crate) static SERVICE_STATUS_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn clear_service_status_cache() {
    SERVICE_STATUS_EPOCH.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    service_observations::invalidate();
    if let Ok(mut g) = SERVICE_INFO_CACHE.write() {
        g.clear();
    }
    if let Ok(mut g) = PM2_SERVICES_CACHE.write() {
        g.0 = None;
        g.1 = None;
    }
}

pub fn should_pre_stop_on_update(target: &str) -> bool {
    let clean = resolve_canonical_service_id(target);
    if resolve_service_control_scope(&clean) == "shared-vhost" {
        return false;
    }
    // GitLab's package backs up its database before an upgrade and needs the
    // running services for that.
    !matches!(clean.as_str(), "maintainerr" | "af-maintainerr" | "gitlab")
}

pub fn resolve_canonical_service_id(target: &str) -> String {
    resolve_canonical_service_id_with_catalog(target, &get_package_catalog().unwrap_or_default())
}

pub(crate) fn resolve_canonical_service_id_with_catalog(
    target: &str,
    catalog: &[Package],
) -> String {
    let clean = target
        .trim()
        .trim_end_matches(".service")
        .to_ascii_lowercase();
    match clean.as_str() {
        "af-maintainerr" => "maintainerr".to_string(),
        "af-palate" => "palate".to_string(),
        "af-silo" => "silo".to_string(),
        "af-kasmvnc" => "kasmvnc".to_string(),
        "af-mcvnc" => "mcvnc".to_string(),
        "af-outlinevpn" => "outlinevpn".to_string(),
        "af-gitea-pages" => "gitea-pages".to_string(),
        "af-mchub" => "mchub".to_string(),
        "af-ntfy" => "ntfy".to_string(),
        "af-gokapi" => "gokapi".to_string(),
        "af-memos" => "memos".to_string(),
        "af-miniflux" => "miniflux".to_string(),
        "af-vikunja" => "vikunja".to_string(),
        "af-ollama" => "ollama".to_string(),
        "af-open-webui" => "open-webui".to_string(),
        "af-photoprism" => "photoprism".to_string(),
        "af-code-server" => "code-server".to_string(),
        "af-metube" => "metube".to_string(),
        "af-komga" => "komga".to_string(),
        "af-kapowarr" => "kapowarr".to_string(),
        "af-houndarr" => "houndarr".to_string(),
        "af-bitmagnet" => "bitmagnet".to_string(),
        "af-copyparty" => "copyparty".to_string(),
        "af-stirling-pdf" => "stirling-pdf".to_string(),
        "coolwsd" => "collabora".to_string(),
        "af-readeck" => "readeck".to_string(),
        "af-opengist" => "opengist".to_string(),
        "af-homebox" => "homebox".to_string(),
        "af-actualbudget" => "actualbudget".to_string(),
        "af-changedetection" => "changedetection".to_string(),
        "af-dagu" => "dagu".to_string(),
        "af-olivetin" => "olivetin".to_string(),
        "af-glance" => "glance".to_string(),
        "mumble-server" => "mumble".to_string(),
        "af-tuwunel" => "tuwunel".to_string(),
        "af-kiwix" => "kiwix".to_string(),
        "af-mediamtx" => "mediamtx".to_string(),
        "af-owncast" => "owncast".to_string(),
        "af-goaccess" => "goaccess".to_string(),
        "af-radicale" => "radicale".to_string(),
        "af-nodered" => "nodered".to_string(),
        "af-sshwifty" => "sshwifty".to_string(),
        "af-upsnap" => "upsnap".to_string(),
        "af-stash" => "stash".to_string(),
        "af-mylar3" => "mylar3".to_string(),
        "af-trilium" => "trilium".to_string(),
        "af-tailremote" => "tailremote".to_string(),
        "gitlab-runsvdir" => "gitlab".to_string(),
        "deluged" | "deluge-web" => "deluge".to_string(),
        "paperless" | "paperless-webserver" | "paperless-worker" | "paperless-scheduler" => {
            "paperless-ngx".to_string()
        }
        "dispatcharr-celery" | "dispatcharr-celerybeat" => "dispatcharr".to_string(),
        "novnc-xvnc" | "novnc-session" => "novnc".to_string(),
        "xrdp-sesman" => "xrdp".to_string(),
        "node_exporter" => "prometheus".to_string(),
        "rclone-vfs" => "rclone".to_string(),
        "librespeed.socket" => "librespeed".to_string(),
        "scrutiny-collector" | "scrutiny-collector.timer" => "scrutiny".to_string(),
        "recyclarr.timer" => "recyclarr".to_string(),
        "af-mopidy-scan" | "af-mopidy-scan.timer" => "mopidy".to_string(),
        "af-goaccess-checkpoint" | "af-goaccess-checkpoint.timer" => "goaccess".to_string(),
        "apache2 web server" => "apache2".to_string(),
        "aetherflow api" => "aetherflow-api".to_string(),
        "aetherflow frontend" => "aetherflow-frontend".to_string(),
        _ => {
            if let Some(pkg) = catalog.iter().find(|p| {
                p.name.eq_ignore_ascii_case(&clean)
                    || p.label.eq_ignore_ascii_case(target.trim())
                    || (!p.service_name.is_empty()
                        && p.service_name != "apache2"
                        && p.service_name
                            .trim_end_matches(".service")
                            .eq_ignore_ascii_case(&clean))
            }) {
                return pkg.name.to_ascii_lowercase();
            }
            clean
        }
    }
}

pub fn resolve_service_web_scheme(target: &str, default_port: i32) -> &'static str {
    let clean = resolve_canonical_service_id(target);
    service_web_scheme_for_id(&clean, default_port)
}

pub fn service_web_scheme_for_id(clean: &str, default_port: i32) -> &'static str {
    if clean == "kasmvnc" {
        return "https";
    }
    if default_port > 0
        || matches!(
            clean,
            "nextcloud" | "rutorrent" | "organizr" | "maintainerr" | "palate" | "mcvnc"
        )
    {
        "http"
    } else {
        ""
    }
}

pub fn resolve_service_bind_scope(target: &str) -> &'static str {
    let clean = resolve_canonical_service_id(target);
    service_bind_scope_for_id(&clean)
}

pub fn service_bind_scope_for_id(clean: &str) -> &'static str {
    match clean {
        "qbittorrent" => {
            qbittorrent_bind_scope(mutators::qbittorrent_web_bind_address().as_deref())
        }
        // Fresh installs of these web listeners bind to loopback. A managed
        // vhost can expose them, but the backend port isn't a LAN URL.
        "adguardhome" | "audiobookshelf" | "autobrr" | "autoscan" | "bazarr" | "dispatcharr"
        | "filebot" | "filebrowser" | "flaresolverr" | "flood" | "gitea" | "gitea-pages"
        | "homeassistant" | "invidious" | "jackett" | "kasmvnc" | "kavita" | "librespeed"
        | "lidarr" | "listenarr" | "maintainerr" | "mchub" | "mcvnc" | "mopidy" | "n8n"
        | "navidrome" | "netdata" | "nextcloud" | "notifiarr" | "novnc" | "nzbget" | "ombi"
        | "organizr" | "palate" | "paperless-ngx" | "piped" | "prometheus" | "prowlarr"
        | "pyload" | "qui" | "radarr" | "rclone" | "readarr" | "rutorrent" | "sabnzbd"
        | "scrutiny" | "seedcross" | "sonarr" | "syncthing" | "tautulli" | "thelounge"
        | "threadfin" | "transmission" | "unmanic" | "vaultwarden" | "znc" => "loopback",
        "ntfy" | "gokapi" | "memos" | "miniflux" | "vikunja" | "ollama" | "open-webui"
        | "photoprism" | "code-server" | "metube" => "loopback",
        "komga" | "kapowarr" | "houndarr" | "bitmagnet" | "copyparty" | "stirling-pdf"
        | "collabora" | "readeck" | "opengist" | "homebox" | "actualbudget" | "changedetection"
        | "dagu" | "olivetin" | "glance" | "tuwunel" | "pufferpanel" => "loopback",
        "kiwix" | "mediamtx" | "owncast" | "goaccess" | "bookstack" | "radicale" | "nodered"
        | "sshwifty" => "loopback",
        "upsnap" | "stash" | "mylar3" | "trilium" | "gitlab" | "tailremote" => "loopback",
        _ => "network",
    }
}

pub(crate) fn qbittorrent_bind_scope(address: Option<&str>) -> &'static str {
    if address.is_some_and(|address| {
        address == "*"
            || address
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| !ip.is_loopback())
    }) {
        "network"
    } else {
        "loopback"
    }
}

pub fn resolve_service_control_scope(target: &str) -> &'static str {
    let clean = resolve_canonical_service_id(target);
    service_control_scope_for_id(&clean)
}

pub(crate) fn service_control_scope_for_id(clean: &str) -> &'static str {
    if matches!(clean, "nextcloud" | "rutorrent" | "organizr" | "bookstack") {
        "shared-vhost"
    } else {
        "service"
    }
}

pub fn is_rclone_vfs_configured() -> bool {
    let conf_path = mutators::resolve_config_path("/etc/rclone/rclone.conf");
    let Ok(content) = fs::read_to_string(conf_path) else {
        return false;
    };
    content
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("[remote]"))
}

pub fn resolve_service_component_policies(target: &str) -> Vec<ServiceComponentPolicy> {
    resolve_service_component_policies_with(target, is_rclone_vfs_configured())
}

pub fn resolve_service_component_policies_with(
    target: &str,
    rclone_vfs_configured: bool,
) -> Vec<ServiceComponentPolicy> {
    service_component_policies_with_catalog(
        target,
        rclone_vfs_configured,
        &get_package_catalog().unwrap_or_default(),
    )
}

pub(crate) fn service_component_policies_with_catalog(
    target: &str,
    rclone_vfs_configured: bool,
    catalog: &[Package],
) -> Vec<ServiceComponentPolicy> {
    let clean = resolve_canonical_service_id_with_catalog(target, catalog);
    policies_for_units(
        resolve_service_units_with_catalog(&clean, catalog),
        rclone_vfs_configured,
    )
}

pub(crate) fn policies_for_units(
    units: Vec<String>,
    rclone_vfs_configured: bool,
) -> Vec<ServiceComponentPolicy> {
    units
        .into_iter()
        .map(|unit| {
            let unit_lower = unit.to_ascii_lowercase();
            let (role, configured) = if unit_lower.ends_with(".timer") {
                ("timer", true)
            } else if unit_lower.ends_with(".socket") {
                ("socket", true)
            } else if matches!(
                unit_lower.as_str(),
                "recyclarr" | "scrutiny-collector" | "af-mopidy-scan" | "af-goaccess-checkpoint"
            ) {
                ("oneshot", true)
            } else if unit_lower == "rclone-vfs" {
                ("optional", rclone_vfs_configured)
            } else {
                ("required", true)
            };
            ServiceComponentPolicy {
                unit,
                role,
                configured,
            }
        })
        .collect()
}

pub fn resolve_controllable_service_units(target: &str, action: &str) -> Vec<String> {
    resolve_controllable_service_units_with(target, action, is_rclone_vfs_configured())
}

pub fn resolve_controllable_service_units_with(
    target: &str,
    action: &str,
    rclone_vfs_configured: bool,
) -> Vec<String> {
    let policies = resolve_service_component_policies_with(target, rclone_vfs_configured);
    let mut units: Vec<String> = policies
        .into_iter()
        .filter(|p| match p.role {
            "required" | "timer" | "socket" => true,
            "optional" => p.configured || action == "stop",
            "oneshot" => action == "stop",
            _ => true,
        })
        .map(|p| p.unit)
        .collect();
    if action == "stop" {
        af_release::lifecycle::sort_units_for_stop(&mut units);
    } else {
        af_release::lifecycle::sort_units_for_start(&mut units);
    }
    units
}

pub fn aggregate_component_statuses(
    components: &[ServiceComponentStatus],
    primary_fallback: &str,
) -> (String, String) {
    let primary_unit = components
        .iter()
        .find(|c| c.role == "required")
        .or_else(|| {
            components
                .iter()
                .find(|c| c.role == "timer" || c.role == "socket")
        })
        .or_else(|| components.first())
        .map(|c| c.unit.clone())
        .unwrap_or_else(|| primary_fallback.to_string());

    if components.is_empty() {
        return ("stopped".to_string(), primary_unit);
    }
    if components.iter().any(|component| {
        component.status == "unknown" && (component.role != "optional" || component.configured)
    }) {
        return ("unknown".to_string(), primary_unit);
    }

    let mut required_or_timer_count = 0usize;
    let mut active_required_or_timer = 0usize;
    let mut restarting_required_or_timer = 0usize;
    let mut inactive_required_or_timer = 0usize;
    let mut configured_optional_failed = false;
    let mut oneshot_failed = false;

    for comp in components {
        if comp.status == "not-found"
            && af_release::lifecycle::is_legacy_optional_companion_unit(&comp.unit)
        {
            continue;
        }
        match comp.role.as_str() {
            "required" | "timer" | "socket" => {
                required_or_timer_count += 1;
                match comp.status.as_str() {
                    "running" => active_required_or_timer += 1,
                    "restarting" => restarting_required_or_timer += 1,
                    _ => inactive_required_or_timer += 1,
                }
            }
            "optional" => {
                if comp.configured && comp.status != "running" {
                    configured_optional_failed = true;
                }
            }
            "oneshot" if comp.status == "failed" => {
                oneshot_failed = true;
            }
            _ => {}
        }
    }

    if required_or_timer_count == 0 {
        let any_run = components.iter().any(|c| c.status == "running");
        let status = if any_run { "running" } else { "stopped" };
        return (status.to_string(), primary_unit);
    }

    let status = if active_required_or_timer == required_or_timer_count {
        if configured_optional_failed || oneshot_failed {
            "degraded"
        } else {
            "running"
        }
    } else if active_required_or_timer > 0 {
        if restarting_required_or_timer > 0 && inactive_required_or_timer == 0 {
            "restarting"
        } else {
            "degraded"
        }
    } else if restarting_required_or_timer > 0 {
        "restarting"
    } else {
        "stopped"
    };

    (status.to_string(), primary_unit)
}

/// Resolves a logical package or service name into its concrete systemd unit names.
pub fn resolve_service_units(target: &str) -> Vec<String> {
    resolve_service_units_with_catalog(target, &get_package_catalog().unwrap_or_default())
}

pub(crate) fn resolve_service_units_with_catalog(target: &str, catalog: &[Package]) -> Vec<String> {
    resolve_service_units_with_lookup(target, |lower| {
        catalog.iter().find(|p| {
            p.name.eq_ignore_ascii_case(lower)
                || p.service_name
                    .trim_end_matches(".service")
                    .eq_ignore_ascii_case(lower)
                || p.sandbox_service_ids
                    .iter()
                    .any(|u| u.trim_end_matches(".service").eq_ignore_ascii_case(lower))
        })
    })
}

/// The packages of a catalog by every name [`resolve_service_units_with_catalog`]
/// matches, for resolving many packages without a scan for each.
struct ServiceUnitIndex<'a>(HashMap<Cow<'a, str>, &'a Package>);

impl<'a> ServiceUnitIndex<'a> {
    fn new(catalog: &'a [Package]) -> Self {
        let mut packages = HashMap::with_capacity(catalog.len() * 2);
        for package in catalog {
            let units = std::iter::once(&package.service_name).chain(&package.sandbox_service_ids);
            for name in std::iter::once(package.name.as_str())
                .chain(units.map(|unit| unit.trim_end_matches(".service")))
            {
                // The first package in the catalog wins, as in a scan.
                packages.entry(ascii_lowercase(name)).or_insert(package);
            }
        }
        Self(packages)
    }

    fn resolve(&self, target: &str) -> Vec<String> {
        resolve_service_units_with_lookup(target, |lower| {
            self.0.get(ascii_lowercase(lower).as_ref()).copied()
        })
    }
}

fn ascii_lowercase(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

fn resolve_service_units_with_lookup<'a>(
    target: &str,
    find_package: impl FnOnce(&str) -> Option<&'a Package>,
) -> Vec<String> {
    let clean = target.trim().trim_end_matches(".service").to_string();
    if clean.is_empty() {
        return Vec::new();
    }
    let lower = clean.to_lowercase();
    if let Some(pkg) = find_package(&lower) {
        let primary = if pkg.service_name.is_empty() {
            &pkg.name
        } else {
            &pkg.service_name
        };
        let mut units: Vec<String> = Vec::with_capacity(1 + pkg.sandbox_service_ids.len());
        for unit in std::iter::once(primary).chain(&pkg.sandbox_service_ids) {
            let unit = unit.trim_end_matches(".service");
            if !unit.is_empty() && !units.iter().any(|known| known == unit) {
                units.push(unit.to_string());
            }
        }
        return units;
    }
    match lower.as_str() {
        "deluge" | "deluged" => vec!["deluged".to_string(), "deluge-web".to_string()],
        "mcvnc" => vec!["af-mcvnc".to_string()],
        "kasmvnc" => vec!["af-kasmvnc".to_string()],
        "plex" | "plexmediaserver" => vec!["plexmediaserver".to_string()],
        "emby" | "emby-server" => vec!["emby-server".to_string()],
        "pihole" | "pihole-ftl" => vec!["pihole-FTL".to_string()],
        "transmission" | "transmission-daemon" => vec!["transmission-daemon".to_string()],
        "qbittorrent" | "qbittorrent-nox" => {
            // Check if a templated unit like qbittorrent-nox@<user>.service exists on disk
            for dir in [
                "/etc/systemd/system/multi-user.target.wants",
                "/etc/systemd/system",
            ] {
                if let Ok(entries) = fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let fname = entry.file_name().to_string_lossy().to_string();
                        if fname.starts_with("qbittorrent-nox@") && fname.ends_with(".service") {
                            return vec![fname.trim_end_matches(".service").to_string()];
                        }
                    }
                }
            }
            vec!["qbittorrent".to_string()]
        }
        "paperless" | "paperless-ngx" | "paperless-webserver" => vec![
            "paperless-webserver".to_string(),
            "paperless-worker".to_string(),
            "paperless-scheduler".to_string(),
        ],
        "dispatcharr" => vec![
            "dispatcharr".to_string(),
            "dispatcharr-celery".to_string(),
            "dispatcharr-celerybeat".to_string(),
        ],
        "librespeed" | "librespeed.socket" => {
            vec!["librespeed".to_string(), "librespeed.socket".to_string()]
        }
        "novnc" | "novnc-xvnc" | "novnc-session" => vec![
            "novnc".to_string(),
            "novnc-xvnc".to_string(),
            "novnc-session".to_string(),
        ],
        "xrdp" => vec!["xrdp".to_string(), "xrdp-sesman".to_string()],
        "prometheus" => vec!["prometheus".to_string(), "node_exporter".to_string()],
        "rclone" => vec!["rclone".to_string(), "rclone-vfs".to_string()],
        "scrutiny" => vec![
            "scrutiny".to_string(),
            "scrutiny-collector.timer".to_string(),
            "scrutiny-collector".to_string(),
        ],
        "recyclarr" => vec!["recyclarr.timer".to_string(), "recyclarr".to_string()],
        "mopidy" => vec![
            "mopidy".to_string(),
            "af-mopidy-scan.timer".to_string(),
            "af-mopidy-scan".to_string(),
        ],
        "piped" => vec![
            "af-piped".to_string(),
            "af-piped-api".to_string(),
            "af-piped-proxy".to_string(),
        ],
        "invidious" => vec![
            "af-invidious".to_string(),
            "af-invidious-companion".to_string(),
        ],
        "maintainerr" => vec!["af-maintainerr".to_string()],
        "palate" => vec!["af-palate".to_string()],
        "silo" => vec!["af-silo".to_string()],
        "wireguard" => vec!["wg-quick@wg0".to_string()],
        "tailscale" => vec!["tailscaled".to_string()],
        "outlinevpn" | "af-outlinevpn" => vec!["af-outlinevpn".to_string()],
        "gitea-pages" | "af-gitea-pages" => vec!["af-gitea-pages".to_string()],
        "mchub" | "af-mchub" => vec!["af-mchub".to_string()],
        "ntfy" | "af-ntfy" => vec!["af-ntfy".to_string()],
        "gokapi" | "af-gokapi" => vec!["af-gokapi".to_string()],
        "memos" | "af-memos" => vec!["af-memos".to_string()],
        "miniflux" | "af-miniflux" => vec!["af-miniflux".to_string()],
        "vikunja" | "af-vikunja" => vec!["af-vikunja".to_string()],
        "ollama" | "af-ollama" => vec!["af-ollama".to_string()],
        "open-webui" | "af-open-webui" => vec!["af-open-webui".to_string()],
        "photoprism" | "af-photoprism" => vec!["af-photoprism".to_string()],
        "code-server" | "af-code-server" => vec!["af-code-server".to_string()],
        "metube" | "af-metube" => vec!["af-metube".to_string()],
        "komga" | "af-komga" => vec!["af-komga".to_string()],
        "kapowarr" | "af-kapowarr" => vec!["af-kapowarr".to_string()],
        "houndarr" | "af-houndarr" => vec!["af-houndarr".to_string()],
        "bitmagnet" | "af-bitmagnet" => vec!["af-bitmagnet".to_string()],
        "copyparty" | "af-copyparty" => vec!["af-copyparty".to_string()],
        "stirling-pdf" | "af-stirling-pdf" => vec!["af-stirling-pdf".to_string()],
        "collabora" | "coolwsd" => vec!["coolwsd".to_string()],
        "readeck" | "af-readeck" => vec!["af-readeck".to_string()],
        "opengist" | "af-opengist" => vec!["af-opengist".to_string()],
        "homebox" | "af-homebox" => vec!["af-homebox".to_string()],
        "actualbudget" | "af-actualbudget" => vec!["af-actualbudget".to_string()],
        "changedetection" | "af-changedetection" => vec!["af-changedetection".to_string()],
        "dagu" | "af-dagu" => vec!["af-dagu".to_string()],
        "olivetin" | "af-olivetin" => vec!["af-olivetin".to_string()],
        "glance" | "af-glance" => vec!["af-glance".to_string()],
        "mumble" | "mumble-server" => vec!["mumble-server".to_string()],
        "tuwunel" | "af-tuwunel" => vec!["af-tuwunel".to_string()],
        "pufferpanel" => vec!["pufferpanel".to_string()],
        "kiwix" | "af-kiwix" => vec!["af-kiwix".to_string()],
        "mediamtx" | "af-mediamtx" => vec!["af-mediamtx".to_string()],
        "owncast" | "af-owncast" => vec!["af-owncast".to_string()],
        "goaccess" | "af-goaccess" => vec!["af-goaccess".to_string()],
        "radicale" | "af-radicale" => vec!["af-radicale".to_string()],
        "nodered" | "af-nodered" => vec!["af-nodered".to_string()],
        "sshwifty" | "af-sshwifty" => vec!["af-sshwifty".to_string()],
        "upsnap" | "af-upsnap" => vec!["af-upsnap".to_string()],
        "stash" | "af-stash" => vec!["af-stash".to_string()],
        "mylar3" | "af-mylar3" => vec!["af-mylar3".to_string()],
        "trilium" | "af-trilium" => vec!["af-trilium".to_string()],
        "tailremote" | "af-tailremote" => vec!["af-tailremote".to_string()],
        "gitlab" | "gitlab-runsvdir" => vec!["gitlab-runsvdir".to_string()],
        "mysql" | "mariadb" => vec!["mariadb".to_string()],
        "nfs" | "nfs-server" | "nfs-kernel-server" => vec!["nfs-kernel-server".to_string()],
        "samba" | "smbd" => vec!["smbd".to_string()],
        _ => vec![clean],
    }
}

pub fn format_uptime_duration(dur: chrono::Duration) -> String {
    let total_secs = dur.num_seconds();
    if total_secs < 0 {
        return "Active".to_string();
    }
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    if days > 0 {
        format!("{}d {}h", days, hours)
    } else if hours > 0 {
        format!("{}h {}m", hours, mins)
    } else if mins > 0 {
        format!("{}m", mins)
    } else {
        "Just started".to_string()
    }
}

/// Formats systemd's `ActiveEnterTimestamp` string into a concise human-readable uptime.
pub fn format_uptime(enter_timestamp: &str) -> String {
    let raw = enter_timestamp.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("n/a") {
        return "Active".to_string();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return format_uptime_duration(Utc::now().signed_duration_since(dt.with_timezone(&Utc)));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        return format_uptime_duration(Utc::now().signed_duration_since(dt.with_timezone(&Utc)));
    }

    // systemd format: "Mon 2026-03-30 12:34:56 UTC" or "2026-03-30 12:34:56 UTC"
    let mut tokens = raw.split_whitespace();
    let date_and_time = match (tokens.next(), tokens.next(), tokens.next()) {
        (Some(day), Some(date), Some(time)) if day.chars().all(|c| c.is_ascii_alphabetic()) => {
            Some((date, time))
        }
        (Some(date), Some(time), _) => Some((date, time)),
        _ => None,
    };
    if let Some((date, time)) = date_and_time {
        if let (Ok(date), Ok(time)) = (
            NaiveDate::parse_from_str(date, "%Y-%m-%d"),
            NaiveTime::parse_from_str(time, "%H:%M:%S%.f"),
        ) {
            let entered = Utc.from_utc_datetime(&NaiveDateTime::new(date, time));
            return format_uptime_duration(Utc::now().signed_duration_since(entered));
        }
    }

    "Active".to_string()
}

/// Status, uptime and primary unit of a service, from `systemctl show` with a
/// short in-memory cache and graceful fallback on non-systemd platforms.
pub fn get_service_info(service_name: &str) -> (String, String, String) {
    let (status, uptime, primary_unit, _components) = get_service_info_detailed(service_name);
    (status, uptime, primary_unit)
}

/// Query a concrete unit without expanding it into all companion units.
pub fn get_systemd_unit_info(unit: &str) -> (String, String, String) {
    get_systemd_units_info(vec![unit.to_string()], unit)
}

pub fn get_service_info_detailed(
    service_name: &str,
) -> (String, String, String, Vec<ServiceComponentStatus>) {
    let policies = resolve_service_component_policies(service_name);
    get_service_info_for_policies(service_name, policies)
}

pub(crate) fn get_service_info_for_policies(
    service_name: &str,
    policies: Vec<ServiceComponentPolicy>,
) -> (String, String, String, Vec<ServiceComponentStatus>) {
    let mut statuses = query_systemd_units_batch(&policies).into_iter();
    service_info_from_observations(service_name, policies, |_| {
        statuses.next().unwrap_or_else(unknown_unit_status)
    })
}

pub(crate) fn service_info_from_observations(
    service_name: &str,
    policies: Vec<ServiceComponentPolicy>,
    mut observe: impl FnMut(&ServiceComponentPolicy) -> (String, String),
) -> (String, String, String, Vec<ServiceComponentStatus>) {
    if policies.is_empty() {
        return (
            "stopped".to_string(),
            "-".to_string(),
            service_name.to_string(),
            Vec::new(),
        );
    }

    let mut components = Vec::with_capacity(policies.len());
    let mut best_uptime = "-".to_string();

    for policy in &policies {
        let (unit_status, unit_uptime) = observe(policy);
        if matches!(policy.role, "required" | "timer" | "socket")
            && unit_status == "running"
            && best_uptime == "-"
            && unit_uptime != "-"
        {
            best_uptime = unit_uptime;
        }
        let configured = if unit_status == "not-found"
            && af_release::lifecycle::is_legacy_optional_companion_unit(&policy.unit)
        {
            false
        } else {
            policy.configured
        };
        components.push(ServiceComponentStatus {
            unit: policy.unit.clone(),
            role: policy.role.to_string(),
            status: unit_status,
            configured,
        });
    }

    let (agg_status, primary_unit) = aggregate_component_statuses(&components, service_name);
    let agg_uptime = match agg_status.as_str() {
        "running" | "degraded" => {
            if best_uptime == "-" {
                "Active".to_string()
            } else {
                best_uptime
            }
        }
        "restarting" => "Transitioning".to_string(),
        _ => "-".to_string(),
    };

    (agg_status, agg_uptime, primary_unit, components)
}

pub fn classify_systemd_unit_show_output(stdout: &str, role: &str) -> (String, String) {
    let mut load_state = String::new();
    let mut active_state = String::new();
    let mut sub_state = String::new();
    let mut enter_ts = String::new();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "LoadState" => load_state = v.trim().to_lowercase(),
                "ActiveState" => active_state = v.trim().to_lowercase(),
                "SubState" => sub_state = v.trim().to_lowercase(),
                "ActiveEnterTimestamp" => enter_ts = v.trim().to_string(),
                _ => {}
            }
        }
    }
    if (active_state.is_empty() && sub_state.is_empty()) || load_state == "error" {
        ("unknown".to_string(), "-".to_string())
    } else if active_state == "active"
        || matches!(
            sub_state.as_str(),
            "running" | "exited" | "listening" | "waiting" | "elapsed"
        )
    {
        ("running".to_string(), format_uptime(&enter_ts))
    } else if matches!(
        active_state.as_str(),
        "activating" | "deactivating" | "reloading"
    ) {
        ("restarting".to_string(), "Transitioning".to_string())
    } else if active_state == "failed" || sub_state == "failed" {
        ("failed".to_string(), "-".to_string())
    } else if load_state == "not-found"
        && active_state == "inactive"
        && (sub_state.is_empty() || sub_state == "dead")
    {
        ("not-found".to_string(), "-".to_string())
    } else if role == "oneshot" && (active_state == "inactive" || sub_state == "dead") {
        ("idle".to_string(), "-".to_string())
    } else {
        ("stopped".to_string(), "-".to_string())
    }
}

const UNIT_QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a unit's status is reused.
const UNIT_STATUS_TTL: Duration = Duration::from_secs(3);
/// Units per `systemctl show` call. Keeps its answer far below the output limit.
pub(crate) const MAX_UNITS_PER_SHOW: usize = 96;
/// systemctl asks for one unit after the other, about a millisecond each. More
/// units than this are split over calls that run side by side.
const MIN_UNITS_PER_SHOW: usize = 16;
const MAX_PARALLEL_SHOWS: usize = 4;

fn unknown_unit_status() -> (String, String) {
    ("unknown".to_string(), "-".to_string())
}

/// Whether `systemctl show` takes `unit` as the name of one unit. It reads other
/// text as an option, a pattern, a path or a process ID, and one name it refuses
/// ends a call for many units.
pub(crate) fn is_queryable_unit_name(unit: &str) -> bool {
    // systemd allows 255 bytes, including a suffix that systemctl may add.
    const MAX_LENGTH: usize = 255 - ".service".len();
    let is_template = unit.split_once('@').is_some_and(|(name, instance)| {
        name.is_empty() || instance.is_empty() || instance.starts_with('.')
    });
    !unit.is_empty()
        && unit.len() <= MAX_LENGTH
        && !unit.starts_with('-')
        && !unit.contains("..")
        && !is_template
        && !unit.bytes().all(|byte| byte.is_ascii_digit())
        && unit
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":-_.\\@".contains(&byte))
}

/// The answer of `systemctl show` for many units, one block per unit.
pub(crate) fn systemd_show_blocks(stdout: &str) -> impl Iterator<Item = &str> {
    stdout
        .split("\n\n")
        .filter(|block| !block.trim().is_empty())
}

fn unit_cache_key(unit: &str, role: &str, configured: bool) -> String {
    format!("unit:{unit}:{role}:{configured}")
}

fn cached_unit_statuses(policies: &[ServiceComponentPolicy]) -> Vec<Option<(String, String)>> {
    let Ok(cache) = SERVICE_INFO_CACHE.read() else {
        return vec![None; policies.len()];
    };
    let now = Instant::now();
    policies
        .iter()
        .map(|policy| {
            cache
                .get(&unit_cache_key(
                    &policy.unit,
                    policy.role,
                    policy.configured,
                ))
                .filter(|(_, expires_at)| now < *expires_at)
                .map(|((status, uptime, _), _)| (status.clone(), uptime.clone()))
        })
        .collect()
}

/// Keeps statuses that were read since `epoch`, unless the cache was cleared
/// after that.
fn cache_unit_statuses<'a>(
    epoch: u64,
    statuses: impl Iterator<Item = (&'a ServiceComponentPolicy, &'a (String, String))>,
) {
    let Ok(mut cache) = SERVICE_INFO_CACHE.write() else {
        return;
    };
    if SERVICE_STATUS_EPOCH.load(std::sync::atomic::Ordering::Acquire) != epoch {
        return;
    }
    let expires_at = Instant::now() + UNIT_STATUS_TTL;
    for (policy, (status, uptime)) in statuses {
        cache.insert(
            unit_cache_key(&policy.unit, policy.role, policy.configured),
            (
                (status.clone(), uptime.clone(), policy.unit.clone()),
                expires_at,
            ),
        );
    }
}

fn units_per_show(units: usize) -> usize {
    let calls = units
        .div_ceil(MIN_UNITS_PER_SHOW)
        .min(MAX_PARALLEL_SHOWS)
        .max(units.div_ceil(MAX_UNITS_PER_SHOW));
    units.div_ceil(calls.max(1)).max(1)
}

fn start_systemd_show(
    policies: &[&ServiceComponentPolicy],
    timeout: Duration,
) -> std::io::Result<StatusCommand> {
    let mut args = Vec::with_capacity(3 + policies.len());
    args.extend([
        "show",
        "--property=Id,LoadState,ActiveState,SubState,ActiveEnterTimestamp",
        "--",
    ]);
    args.extend(policies.iter().map(|policy| policy.unit.as_str()));
    StatusCommand::start("systemctl", &args, timeout)
}

/// Statuses from one `systemctl show`. `None` unless it answers for every unit
/// that it was asked about.
fn systemd_show_statuses(
    policies: &[&ServiceComponentPolicy],
    output: &std::process::Output,
) -> Option<Vec<(String, String)>> {
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let blocks: Vec<&str> = systemd_show_blocks(&stdout).collect();
    let is_complete = blocks.len() == policies.len()
        && blocks
            .iter()
            .all(|block| block.lines().any(|line| line.starts_with("Id=")));
    is_complete.then(|| {
        blocks
            .iter()
            .zip(policies)
            .map(|(block, policy)| classify_systemd_unit_show_output(block, policy.role))
            .collect()
    })
}

/// Reads many units with a few `systemctl` calls. Returns one entry per policy,
/// in order. `None` means that the unit has to be queried on its own: it was the
/// only one to ask for, or systemd did not answer for its whole group.
pub(crate) fn query_systemd_units_batch_with_timeout(
    policies: &[ServiceComponentPolicy],
    timeout: Duration,
) -> Vec<Option<(String, String)>> {
    let epoch = SERVICE_STATUS_EPOCH.load(std::sync::atomic::Ordering::Acquire);
    let mut statuses = cached_unit_statuses(policies);
    if !cfg!(target_os = "linux") {
        return statuses;
    }
    let mut missing = Vec::new();
    for (index, (policy, status)) in policies.iter().zip(&mut statuses).enumerate() {
        if status.is_some() {
            continue;
        }
        if is_queryable_unit_name(&policy.unit) {
            missing.push(index);
        } else {
            *status = Some(unknown_unit_status());
        }
    }
    if missing.len() < 2 {
        return statuses;
    }

    let calls: Vec<_> = missing
        .chunks(units_per_show(missing.len()))
        .map(|group| {
            let units: Vec<_> = group.iter().map(|index| &policies[*index]).collect();
            let call = start_systemd_show(&units, timeout);
            (group, units, call)
        })
        .collect();
    let mut answered = Vec::with_capacity(missing.len());
    for (group, units, call) in calls {
        let answers = call
            .and_then(StatusCommand::wait)
            .ok()
            .and_then(|output| systemd_show_statuses(&units, &output));
        answered.extend(group.iter().zip(answers.into_iter().flatten()));
    }
    cache_unit_statuses(
        epoch,
        answered
            .iter()
            .map(|(index, status)| (&policies[**index], status)),
    );
    for (index, status) in answered {
        statuses[*index] = Some(status);
    }
    statuses
}

/// Status and uptime per policy, in order. Takes no longer than one query after
/// the other could.
pub(crate) fn query_systemd_units_batch(
    policies: &[ServiceComponentPolicy],
) -> Vec<(String, String)> {
    let budget = UNIT_QUERY_TIMEOUT.saturating_mul(policies.len().try_into().unwrap_or(u32::MAX));
    let started = Instant::now();
    query_systemd_units_batch_with_timeout(policies, UNIT_QUERY_TIMEOUT)
        .into_iter()
        .zip(policies)
        .map(|(status, policy)| {
            status.unwrap_or_else(|| {
                query_systemd_unit_with_timeout(
                    &policy.unit,
                    policy.role,
                    policy.configured,
                    budget
                        .saturating_sub(started.elapsed())
                        .min(UNIT_QUERY_TIMEOUT),
                )
            })
        })
        .collect()
}

pub(crate) fn query_systemd_unit_with_timeout(
    unit: &str,
    role: &'static str,
    configured: bool,
    timeout: Duration,
) -> (String, String) {
    let epoch = SERVICE_STATUS_EPOCH.load(std::sync::atomic::Ordering::Acquire);
    let policy = ServiceComponentPolicy {
        unit: unit.to_string(),
        role,
        configured,
    };
    if let Some(status) = cached_unit_statuses(std::slice::from_ref(&policy)).remove(0) {
        return status;
    }
    if !is_queryable_unit_name(unit) {
        return unknown_unit_status();
    }

    #[cfg(target_os = "linux")]
    let resolved = match status_command_output(
        "systemctl",
        &[
            "show",
            unit,
            "--property=LoadState,ActiveState,SubState,ActiveEnterTimestamp",
        ],
        timeout,
    ) {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            classify_systemd_unit_show_output(&stdout, role)
        }
        _ => unknown_unit_status(),
    };

    #[cfg(not(target_os = "linux"))]
    let resolved = if role == "oneshot" {
        ("idle".to_string(), "-".to_string())
    } else if role == "optional" && !configured {
        ("stopped".to_string(), "-".to_string())
    } else {
        ("running".to_string(), "Active".to_string())
    };

    cache_unit_statuses(epoch, std::iter::once((&policy, &resolved)));
    resolved
}

/// Runs status commands for callers that are not async. One runtime serves every
/// call, and callers wait on a plain channel, which is allowed inside another
/// runtime too.
///
/// `bounded_command::output_blocking` is similar, but it waits up to five more
/// seconds for a process that cannot be killed. A status poll has three in all.
fn status_command_runtime() -> std::io::Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: once_cell::sync::OnceCell<tokio::runtime::Runtime> =
        once_cell::sync::OnceCell::new();
    RUNTIME.get_or_try_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("af-status-command")
            .enable_all()
            .build()
    })
}

pub(crate) fn status_command_output(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    StatusCommand::start(program, args, timeout)?.wait()
}

/// A status command that runs while its caller does something else.
struct StatusCommand(std::sync::mpsc::Receiver<std::io::Result<std::process::Output>>);

impl StatusCommand {
    fn start(program: &str, args: &[&str], timeout: Duration) -> std::io::Result<Self> {
        let command = status_command(program, args);
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        status_command_runtime()?.spawn(async move {
            let _ = send.send(bounded_status_output(command, timeout).await);
        });
        Ok(Self(receive))
    }

    fn wait(self) -> std::io::Result<std::process::Output> {
        self.0
            .recv()
            .map_err(|_| std::io::Error::other("service status command worker panicked"))?
    }
}

fn status_command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

async fn bounded_status_output(
    command: Command,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    af_runner::bounded_command::output(command, timeout, 1024 * 1024).await
}

pub(crate) async fn async_status_command_output(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    bounded_status_output(status_command(program, args), timeout).await
}

pub(crate) fn get_systemd_units_info(
    units: Vec<String>,
    service_name: &str,
) -> (String, String, String) {
    let primary_unit = units
        .first()
        .cloned()
        .unwrap_or_else(|| service_name.to_string());
    if units.is_empty() {
        return ("stopped".to_string(), "-".to_string(), primary_unit);
    }

    let mut any_running = false;
    let mut any_restarting = false;
    let mut all_not_found = true;
    let mut best_uptime = "-".to_string();

    let policies: Vec<ServiceComponentPolicy> = units
        .into_iter()
        .map(|unit| ServiceComponentPolicy {
            unit,
            role: "required",
            configured: true,
        })
        .collect();
    for (status, uptime) in query_systemd_units_batch(&policies) {
        if status == "unknown" {
            return (status, "-".to_string(), primary_unit);
        }
        if status != "not-found" {
            all_not_found = false;
        }
        if status == "running" {
            any_running = true;
            if best_uptime == "-" {
                best_uptime = uptime;
            }
        } else if status == "restarting" {
            any_restarting = true;
        }
    }

    if any_running {
        ("running".to_string(), best_uptime, primary_unit)
    } else if any_restarting {
        (
            "restarting".to_string(),
            "Transitioning".to_string(),
            primary_unit,
        )
    } else if all_not_found {
        ("not-found".to_string(), "-".to_string(), primary_unit)
    } else {
        ("stopped".to_string(), "-".to_string(), primary_unit)
    }
}

pub fn get_pm2_services() -> anyhow::Result<HashMap<String, (String, String)>> {
    get_pm2_services_with_timeout(Duration::from_secs(2))
}

pub(crate) fn get_pm2_services_with_timeout(
    timeout: Duration,
) -> anyhow::Result<HashMap<String, (String, String)>> {
    let epoch = SERVICE_STATUS_EPOCH.load(std::sync::atomic::Ordering::Acquire);
    let now = Instant::now();
    if let Ok(cache) = PM2_SERVICES_CACHE.read() {
        if cache.1.is_some_and(|expires| now < expires) {
            return cache
                .0
                .clone()
                .ok_or_else(|| anyhow::anyhow!("PM2 inventory unavailable"));
        }
    }
    let result = (|| -> anyhow::Result<HashMap<String, (String, String)>> {
        let mut map = HashMap::new();
        #[cfg(target_os = "linux")]
        {
            let out = status_command_output("pm2", &["jlist"], timeout)?;
            anyhow::ensure!(out.status.success(), "PM2 inventory command failed");
            let entries: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout)?;
            for item in entries {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("PM2 process name missing"))?;
                let pm2_env = item.get("pm2_env");
                let raw_status = pm2_env
                    .and_then(|e| e.get("status"))
                    .and_then(|v| v.as_str());
                let status = match raw_status {
                    Some("online") => "running",
                    Some("launching" | "stopping" | "waiting restart") => "restarting",
                    Some("stopped" | "errored") => "stopped",
                    _ => "unknown",
                };
                let uptime = if status == "running" {
                    pm2_env
                        .and_then(|e| e.get("pm_uptime"))
                        .and_then(|v| v.as_i64())
                        .filter(|&ms| ms > 0 && Utc::now().timestamp_millis() >= ms)
                        .map(|ms| {
                            format_uptime_duration(chrono::Duration::milliseconds(
                                Utc::now().timestamp_millis() - ms,
                            ))
                        })
                        .unwrap_or_else(|| "Active".into())
                } else {
                    "-".into()
                };
                anyhow::ensure!(
                    map.insert(name.to_string(), (status.to_string(), uptime))
                        .is_none(),
                    "duplicate PM2 process name"
                );
            }
        }
        Ok(map)
    })();
    if let Ok(mut cache) = PM2_SERVICES_CACHE.write() {
        if SERVICE_STATUS_EPOCH.load(std::sync::atomic::Ordering::Acquire) == epoch {
            *cache = (
                result.as_ref().ok().cloned(),
                Some(Instant::now() + Duration::from_secs(3)),
            );
        }
    }
    result
}

pub fn get_pm2_service_info(service_name: &str) -> (String, String) {
    let map = match get_pm2_services() {
        Ok(map) => map,
        Err(_) => return ("unknown".into(), "-".into()),
    };
    pm2_service_info_from_observations(&map, service_name)
}

pub(crate) fn pm2_service_info_from_observations(
    map: &HashMap<String, (String, String)>,
    service_name: &str,
) -> (String, String) {
    if let Some(info) = map.get(service_name) {
        return info.clone();
    }
    for (k, v) in map {
        if k.eq_ignore_ascii_case(service_name) {
            return v.clone();
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        return ("running".to_string(), "Active".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        ("stopped".to_string(), "-".to_string())
    }
}

/// Unknown lifecycle state is an error, never an empty inventory.
pub fn get_active_services() -> anyhow::Result<HashMap<String, ServiceStatusItem>> {
    get_active_services_with_jobs(&package_job_snapshot()?)
}

pub fn get_active_services_with_jobs(
    jobs: &PackageJobSnapshot,
) -> anyhow::Result<HashMap<String, ServiceStatusItem>> {
    let deadline = Instant::now() + service_observations::OBSERVATION_BUDGET;
    lifecycle_cache::observe(jobs);
    let mut pkgs = get_package_catalog()?;
    let installed_packages = populate_package_core_statuses(&mut pkgs, jobs)?;
    let rclone_vfs_configured = is_rclone_vfs_configured();
    let included = |package: &Package| {
        package.status == "installed"
            || jobs.active.contains_key(&package.name)
            || jobs
                .outcomes
                .get(&package.name)
                .is_some_and(|outcome| outcome.status != "completed")
    };
    let mut core_units = INVENTORY_CORE_UNITS.to_vec();
    if ["/etc", "/run", "/usr/local/lib", "/usr/lib", "/lib"]
        .into_iter()
        .any(|root| {
            mutators::resolve_config_path(&format!(
                "{root}/systemd/system/aetherflow-frontend.service"
            ))
            .is_file()
        })
    {
        core_units.push(("aetherflow-frontend", "AetherFlow Frontend"));
    }
    let core_policies = policies_for_units(
        core_units
            .iter()
            .map(|(unit, _)| unit.to_string())
            .collect(),
        rclone_vfs_configured,
    );
    let mut policies = core_policies.clone();
    let mut include_pm2 = false;
    let mut metadata = Vec::new();
    let unit_index = ServiceUnitIndex::new(&pkgs);
    // Each package with its units and their policies. PM2 packages have neither.
    let mut inventory = Vec::new();
    for package in pkgs.iter().filter(|package| included(package)) {
        metadata.push(package.name.clone());
        if package.service_type == "pm2" {
            include_pm2 = true;
            inventory.push((package, Vec::new(), Vec::new()));
        } else {
            let units = unit_index.resolve(&package.name);
            let unit_policies = policies_for_units(units.clone(), rclone_vfs_configured);
            policies.extend(unit_policies.iter().cloned());
            inventory.push((package, units, unit_policies));
        }
    }
    let observations = service_observations::collect(policies, include_pm2, metadata, deadline);
    let mut map = HashMap::new();
    for ((unit, label), policy) in core_units.into_iter().zip(core_policies) {
        let (status, uptime, _, components) =
            service_info_from_observations(unit, vec![policy], |policy| {
                observations.systemd(policy)
            });
        map.insert(
            label.to_string(),
            ServiceStatusItem {
                id: unit.to_string(),
                status,
                uptime,
                version: if unit == "apache2" {
                    "system".to_string()
                } else {
                    af_release::runtime::runtime_identity().version.clone()
                },
                managed_by: "systemd".to_string(),
                process: unit.to_string(),
                bind_scope: "network".to_string(),
                control_scope: "service".to_string(),
                components,
                units: vec![unit.to_string()],
                ..Default::default()
            },
        );
    }

    // 2. Installed & Active-Job Packages
    let ingress_map: HashMap<String, af_models::AppIngressConfig> =
        af_db::get_all_app_ingress_configs()?
            .into_iter()
            .map(|c| (c.app_name.clone(), c))
            .collect();
    let base_domain = resolve_base_domain();
    let launch_host = mutators::detect_lan_ip();
    for (p, systemd_units, systemd_policies) in inventory {
        let active_job = jobs.active.get(&p.name).cloned();
        let svc_name = if p.service_name.is_empty() {
            p.name.clone()
        } else {
            p.service_name.clone()
        };
        let managed_by = if p.service_type == "pm2" {
            "pm2"
        } else {
            "systemd"
        };

        let units = if managed_by == "systemd" {
            systemd_units
        } else {
            vec![svc_name.clone()]
        };

        let (mut svc_status, mut svc_uptime, primary_proc, components) = if managed_by == "pm2" {
            let (st, up) = observations.pm2(&svc_name);
            (
                st.clone(),
                up,
                svc_name.clone(),
                vec![ServiceComponentStatus {
                    unit: svc_name.clone(),
                    role: "required".to_string(),
                    status: st,
                    configured: true,
                }],
            )
        } else {
            service_info_from_observations(&p.name, systemd_policies, |policy| {
                observations.systemd(policy)
            })
        };

        let mut job_id = String::new();
        let mut job_status = String::new();
        let mut progress = 0;
        let mut log_line = String::new();
        let mut started_at = String::new();
        if let Some(job) = active_job {
            job_id = job.job_id;
            job_status = job.status.clone();
            progress = job.progress;
            log_line = job.last_line;
            started_at = job.started_at;
            if p.status != "installed" {
                svc_status = job.status;
                svc_uptime = "In progress".to_string();
            }
        }

        let runtime_meta = observations.runtime_meta(&p.name);
        let ing = ingress_map.get(&p.name);
        let mut active_port = ing
            .map(|c| c.listen_port)
            .filter(|&port| port > 0)
            .unwrap_or(0);
        if active_port <= 0 && runtime_meta.configured_port > 0 {
            active_port = runtime_meta.configured_port;
        }
        if active_port <= 0 && p.default_port > 0 {
            active_port = p.default_port;
        }

        let internal_domain = resolve_app_internal_domain(&p.name);

        let mut public_domain = ing.map(|c| c.public_domain.clone()).unwrap_or_default();
        if public_domain.is_empty() && !base_domain.is_empty() && active_port > 0 {
            public_domain = format_app_public_domain(&p.name, &base_domain);
        }

        let external_access_enabled = ing.is_some_and(|c| c.external_access_enabled);
        let tls_enabled = ing
            .map(|c| c.tls_enabled)
            .unwrap_or(!public_domain.is_empty());

        // An absent measurement remains unknown; it is not evidence of latest.
        let version = p.installed_version.clone();
        let web_scheme =
            service_web_scheme_for_id(&p.name, active_port.max(p.default_port)).to_string();
        let bind_scope = service_bind_scope_for_id(&p.name).to_string();
        let control_scope = service_control_scope_for_id(&p.name).to_string();

        let installed = installed_packages.contains(&p.name);
        let web_path = if installed {
            af_models::app_metadata::effective_app_web_path(&runtime_meta.url_base, &p.web_path)
        } else {
            p.web_path.clone()
        };
        let (launch_url, launch_scope) = if installed {
            launch_target(&p.name, active_port, &web_path, ing, &launch_host)
        } else {
            (None, Some(af_models::APP_LAUNCH_SCOPE_UNAVAILABLE.into()))
        };
        let display_name = p.label_or_name();
        anyhow::ensure!(
            !map.contains_key(&display_name),
            "duplicate service inventory label: {display_name}"
        );
        map.insert(
            display_name,
            ServiceStatusItem {
                id: p.name.clone(),
                status: svc_status,
                uptime: svc_uptime,
                version,
                managed_by: managed_by.to_string(),
                process: if primary_proc.is_empty() {
                    svc_name
                } else {
                    primary_proc
                },
                default_port: p.default_port,
                active_port,
                api_key: runtime_meta.api_key,
                internal_domain,
                public_domain,
                external_access_enabled,
                tls_enabled,
                web_path,
                launch_url,
                launch_scope,
                web_scheme,
                bind_scope,
                control_scope,
                components,
                units,
                installed_version: p.installed_version.clone(),
                latest_version: p.latest_version.clone(),
                update_available: p.update_available,
                update_checked_at: p.update_checked_at.clone(),
                update_url: p.update_url.clone(),
                update_error: p.update_error.clone(),
                job_id,
                job_status,
                progress,
                log_line,
                started_at,
                last_job: jobs.outcomes.get(&p.name).cloned(),
            },
        );
    }
    Ok(map)
}

pub(crate) trait PackageExt {
    fn label_or_name(&self) -> String;
}

impl PackageExt for Package {
    fn label_or_name(&self) -> String {
        if !self.label.is_empty() {
            self.label.clone()
        } else {
            self.name.clone()
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod batch_tests {
    use super::*;
    use crate::inventory_regressions::{isolated, Fixture};
    use std::io::ErrorKind;

    /// Answers `systemctl show` for any number of units. The unit name decides
    /// the state. `AF_SHOW_FAULT` breaks calls for more than one unit.
    const SHOW: &str = r#"
test "$1" = show || exit 92
printf '%s\n' "$*" >> "$AF_STATUS_CALLS"
shift
units=0
for word; do case "$word" in -*) ;; *) units=$((units + 1));; esac; done
printed=0
for unit; do
  case "$unit" in -*) continue;; esac
  if [ $units -gt 1 ] && [ $printed -eq 1 ]; then
    case "$AF_SHOW_FAULT" in
      refused) echo 'Unit name is not valid.' >&2; exit 1;;
      short) exit 0;;
    esac
  fi
  [ $printed -eq 0 ] || echo
  printed=$((printed + 1))
  load=loaded active=active sub=running
  case "$unit" in
    *failed*) active=failed sub=failed;;
    *starting*) active=activating sub=start;;
    *missing*) load=not-found active=inactive sub=dead;;
    *idle*) active=inactive sub=dead;;
  esac
  [ "$AF_SHOW_FAULT" = nameless ] || echo "Id=$unit.service"
  printf 'LoadState=%s\nActiveState=%s\nSubState=%s\nActiveEnterTimestamp=\n' $load $active $sub
done
"#;

    fn policy(unit: impl Into<String>, role: &'static str) -> ServiceComponentPolicy {
        ServiceComponentPolicy {
            unit: unit.into(),
            role,
            configured: true,
        }
    }

    fn calls(fixture: &Fixture) -> Vec<String> {
        let calls = fs::read_to_string(&fixture.calls).unwrap_or_default();
        let _ = fs::remove_file(&fixture.calls);
        calls.lines().map(str::to_string).collect()
    }

    fn units_in(call: &str) -> Vec<&str> {
        let (options, units) = call.split_once(" -- ").expect("units follow `--`");
        assert_eq!(
            options,
            "show --property=Id,LoadState,ActiveState,SubState,ActiveEnterTimestamp"
        );
        units.split(' ').collect()
    }

    #[test]
    fn many_units_are_read_in_a_few_calls_and_keep_their_order() {
        if !isolated(
            "service_status::batch_tests::many_units_are_read_in_a_few_calls_and_keep_their_order",
        ) {
            return;
        }
        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let states = [
            ("unit", "required", "running"),
            ("failed", "required", "failed"),
            ("starting", "required", "restarting"),
            ("missing", "required", "not-found"),
            ("idle", "required", "stopped"),
            ("idle-task", "oneshot", "idle"),
        ];
        for count in [2, 16, 17, 96, 97, 123, 384, 385, 500] {
            clear_service_status_cache();
            let policies: Vec<_> = (0..count)
                .map(|index| {
                    let (state, role, _) = states[index % states.len()];
                    policy(format!("{state}-{index}"), role)
                })
                .collect();
            let statuses = query_systemd_units_batch(&policies);
            assert_eq!(statuses.len(), count);
            for (index, (status, _)) in statuses.iter().enumerate() {
                assert_eq!(status, states[index % states.len()].2, "unit {index}");
            }

            let calls_made = calls(&fixture);
            let limit = count.div_ceil(MIN_UNITS_PER_SHOW).min(MAX_PARALLEL_SHOWS);
            assert_eq!(
                calls_made.len(),
                limit.max(count.div_ceil(MAX_UNITS_PER_SHOW)),
                "{count} units"
            );
            let mut asked: Vec<&str> = Vec::new();
            for call in &calls_made {
                let units = units_in(call);
                assert!(units.len() <= MAX_UNITS_PER_SHOW);
                asked.extend(units);
            }
            asked.sort_unstable();
            let mut expected: Vec<&str> = policies.iter().map(|p| p.unit.as_str()).collect();
            expected.sort_unstable();
            assert_eq!(asked, expected);

            assert_eq!(query_systemd_units_batch(&policies), statuses);
            assert!(calls(&fixture).is_empty(), "answered from the cache");
        }

        // Only units without a cached status are asked for again.
        let policies = [
            policy("unit-0", "required"),
            policy("new-a", "required"),
            policy("new-b", "required"),
        ];
        query_systemd_units_batch(&policies);
        assert_eq!(units_in(&calls(&fixture)[0]), ["new-a", "new-b"]);
        clear_service_status_cache();
        query_systemd_units_batch(&policies);
        assert_eq!(units_in(&calls(&fixture)[0]), ["unit-0", "new-a", "new-b"]);
    }

    #[test]
    fn names_that_are_not_one_unit_never_reach_systemctl() {
        if !isolated(
            "service_status::batch_tests::names_that_are_not_one_unit_never_reach_systemctl",
        ) {
            return;
        }
        let long = "a".repeat(300);
        let refused = [
            "",
            "-H",
            "--force",
            "a b",
            "a\nb",
            "a\0b",
            "a..b",
            "../a",
            "a/b",
            "a*",
            "a?",
            "[a]",
            "$(id)",
            "a;b",
            "foo@",
            "foo@.service",
            "@foo",
            "1234",
            &long,
        ];
        let accepted = [
            "sonarr",
            "pihole-FTL",
            "wg-quick@wg0",
            "librespeed.socket",
            "home-assistant@homeassistant",
            r"mnt-my\x2ddisk.mount",
            "node_exporter",
            "7days",
        ];
        for unit in refused {
            assert!(!is_queryable_unit_name(unit), "{unit:?}");
        }
        for unit in accepted {
            assert!(is_queryable_unit_name(unit), "{unit:?}");
        }

        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let mut policies: Vec<_> = refused.map(|unit| policy(unit, "required")).into();
        policies.insert(3, policy("first", "required"));
        policies.push(policy("last", "required"));
        for (policy, (status, uptime)) in policies.iter().zip(query_systemd_units_batch(&policies))
        {
            let is_unit = matches!(policy.unit.as_str(), "first" | "last");
            assert_eq!(status, if is_unit { "running" } else { "unknown" });
            assert_eq!(uptime, if is_unit { "Active" } else { "-" });
        }
        let made = calls(&fixture);
        assert_eq!(made.len(), 1);
        assert_eq!(units_in(&made[0]), ["first", "last"]);
        for unit in refused {
            assert_eq!(get_systemd_unit_info(unit).0, "unknown");
        }
        assert!(calls(&fixture).is_empty());
    }

    #[test]
    fn units_are_read_one_by_one_if_systemd_does_not_answer_for_a_group() {
        if !isolated("service_status::batch_tests::units_are_read_one_by_one_if_systemd_does_not_answer_for_a_group") {
            return;
        }
        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let policies = [
            policy("main", "required"),
            policy("missing-side", "required"),
            policy("idle-task", "oneshot"),
        ];
        for fault in ["refused", "short", "nameless"] {
            clear_service_status_cache();
            env::set_var("AF_SHOW_FAULT", fault);
            let statuses = query_systemd_units_batch(&policies);
            let statuses: Vec<&str> = statuses.iter().map(|(status, _)| status.as_str()).collect();
            assert_eq!(statuses, ["running", "not-found", "idle"], "{fault}");
            let made = calls(&fixture);
            assert_eq!(units_in(&made[0]).len(), 3, "{fault}");
            assert_eq!(
                made[1..],
                ["main", "missing-side", "idle-task"].map(|unit| format!(
                    "show {unit} --property=LoadState,ActiveState,SubState,ActiveEnterTimestamp"
                )),
                "{fault}"
            );
        }
        env::remove_var("AF_SHOW_FAULT");

        // One group out of several can fail alone.
        clear_service_status_cache();
        fixture.command(
            "systemctl",
            &format!("case \"$*\" in *' -- '*odd*) exit 1;; esac\n{SHOW}"),
        );
        let mut policies: Vec<_> = (0..40)
            .map(|i| policy(format!("unit-{i}"), "required"))
            .collect();
        policies[0].unit = "odd".into();
        let group = units_per_show(policies.len());
        let statuses = query_systemd_units_batch_with_timeout(&policies, UNIT_QUERY_TIMEOUT);
        assert!(statuses[..group].iter().all(Option::is_none));
        assert!(statuses[group..].iter().all(Option::is_some));
        assert!(query_systemd_units_batch(&policies)
            .iter()
            .all(|(status, _)| status == "running"));
    }

    #[test]
    fn a_service_with_companions_takes_one_call() {
        if !isolated("service_status::batch_tests::a_service_with_companions_takes_one_call") {
            return;
        }
        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let policies =
            policies_for_units(resolve_service_units_with_catalog("scrutiny", &[]), false);
        let (status, uptime, primary, components) =
            get_service_info_for_policies("scrutiny", policies);
        assert_eq!((status.as_str(), uptime.as_str()), ("running", "Active"));
        assert_eq!(primary, "scrutiny");
        assert_eq!(components.len(), 3);
        assert_eq!(calls(&fixture).len(), 1);
        let units = ["main", "failed-side"].map(String::from).to_vec();
        assert_eq!(get_systemd_units_info(units, "main").0, "running");
        assert_eq!(calls(&fixture).len(), 1);
    }

    #[test]
    fn statuses_read_before_an_invalidation_are_returned_but_not_kept() {
        if !isolated("service_status::batch_tests::statuses_read_before_an_invalidation_are_returned_but_not_kept") {
            return;
        }
        let fixture = Fixture::new();
        let (started, release) = (fixture.root.join("started"), fixture.root.join("release"));
        fixture.command(
            "systemctl",
            &format!(
                ": > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.01; done\n{SHOW}",
                started.display(),
                release.display()
            ),
        );
        let policies = ["one", "two"].map(|unit| policy(unit, "required"));
        std::thread::scope(|scope| {
            let query = scope.spawn(|| query_systemd_units_batch(&policies));
            while !started.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            clear_service_status_cache();
            fs::write(&release, "").unwrap();
            assert!(query
                .join()
                .unwrap()
                .iter()
                .all(|(status, _)| status == "running"));
        });
        assert!(SERVICE_INFO_CACHE.read().unwrap().is_empty());
        query_systemd_units_batch(&policies);
        assert_eq!(SERVICE_INFO_CACHE.read().unwrap().len(), 2);
    }

    #[test]
    fn an_inventory_reads_every_unit_with_a_few_calls() {
        if !isolated("service_status::batch_tests::an_inventory_reads_every_unit_with_a_few_calls")
        {
            return;
        }
        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let packages: Vec<_> = (0..120)
            .map(|index| {
                let name = format!("fixture-{index}");
                fixture.install(&name);
                Fixture::package(&name, "systemd", &format!("{name}-main.service"))
            })
            .collect();
        fixture.write_packages(&packages);
        for (fault, limit) in [("", 4), ("refused", 4 + 123)] {
            env::set_var("AF_SHOW_FAULT", fault);
            clear_service_status_cache();
            let services = get_active_services().unwrap();
            assert_eq!(services.len(), 123);
            for (name, service) in &services {
                assert_eq!(service.status, "running", "{name}");
                assert_eq!(service.components.len(), 1);
            }
            assert_eq!(services["fixture-7"].units, ["fixture-7-main"]);
            assert_eq!(calls(&fixture).len(), limit);
        }
    }

    fn check_status_commands() {
        let run = |script: &str, timeout| status_command_output("sh", &["-c", script], timeout);
        let long = Duration::from_secs(10);
        let output = run("echo out; echo err >&2; exit 3", long).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(
            (output.stdout, output.stderr),
            (b"out\n".to_vec(), b"err\n".to_vec())
        );
        let error = run("head -c 1100000 /dev/zero", long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        let started = Instant::now();
        let error = run("sleep 30", Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let error = status_command_output("/nonexistent/program", &[], long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn status_commands_run_from_plain_threads() {
        check_status_commands();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(check_status_commands);
            }
        });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn status_commands_run_inside_a_current_thread_runtime() {
        check_status_commands();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn status_commands_run_inside_a_multi_thread_runtime() {
        check_status_commands();
        tokio::task::spawn_blocking(check_status_commands)
            .await
            .unwrap();
    }

    #[test]
    fn the_unit_index_resolves_like_a_catalog_scan() {
        let mut catalog: Vec<Package> =
            serde_json::from_str(crate::EMBEDDED_PACKAGES_JSON).unwrap();
        let automation: HashMap<String, PackageAutomation> =
            serde_json::from_str(crate::EMBEDDED_AUTOMATION_JSON).unwrap();
        for package in &mut catalog {
            if let Some(entry) = automation.get(&package.name) {
                af_models::merge_package_automation(package, entry);
            }
        }
        // A later package that repeats names of an earlier one.
        let mut repeated = catalog[0].clone();
        repeated.name = "Repeated".into();
        repeated.sandbox_service_ids = vec!["Extra.service".into(), "extra".into(), "".into()];
        catalog.push(repeated);

        let index = ServiceUnitIndex::new(&catalog);
        let mut names: Vec<String> = ["", " ", "deluged", "unlisted", "EXTRA.service", "İ"]
            .map(String::from)
            .into();
        for package in &catalog {
            names.push(package.name.clone());
            names.push(package.name.to_uppercase());
            names.push(format!(" {}.service ", package.service_name));
            names.extend(package.sandbox_service_ids.iter().cloned());
        }
        for name in names {
            assert_eq!(
                index.resolve(&name),
                resolve_service_units_with_catalog(&name, &catalog),
                "{name:?}"
            );
        }
        assert_eq!(
            index
                .resolve("extra")
                .iter()
                .filter(|unit| *unit == "Extra")
                .count(),
            1
        );
    }

    #[test]
    fn uptime_is_read_from_every_timestamp_form() {
        let entered = Utc::now() - chrono::Duration::minutes(3 * 60 + 5);
        for format in [
            "%a %Y-%m-%d %H:%M:%S UTC",
            "%a %Y-%m-%d %H:%M:%S%.6f UTC",
            "%Y-%m-%d %H:%M:%S UTC",
            "%Y-%m-%d %H:%M:%S",
            "  %a   %Y-%m-%d   %H:%M:%S  ",
            "%Y-%m-%dT%H:%M:%SZ",
            "%a, %d %b %Y %H:%M:%S +0000",
        ] {
            assert_eq!(
                format_uptime(&entered.format(format).to_string()),
                "3h 5m",
                "{format}"
            );
        }
        for text in [
            "",
            "n/a",
            "Wed",
            "Wed 2026-13-01 00:00:00 UTC",
            "2026-01-01",
            "a b c",
        ] {
            assert_eq!(format_uptime(text), "Active", "{text:?}");
        }
    }

    /// The code that the shared runtime and grouped calls replaced.
    fn previous_unit_status(unit: &str) -> (String, String) {
        let unit = unit.to_string();
        let output = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async_status_command_output(
                    "systemctl",
                    &[
                        "show",
                        &unit,
                        "--property=LoadState,ActiveState,SubState,ActiveEnterTimestamp",
                    ],
                    UNIT_QUERY_TIMEOUT,
                ))
        })
        .join()
        .unwrap()
        .unwrap();
        classify_systemd_unit_show_output(&String::from_utf8_lossy(&output.stdout), "required")
    }

    /// Run with `-- --ignored --nocapture bench_2a_`. Measures starting processes
    /// against a stand-in for `systemctl`, which answers at once. The real one
    /// also waits for systemd, about a millisecond per unit.
    #[test]
    #[ignore = "benchmark"]
    fn bench_2a_status_of_123_units() {
        let name = "service_status::batch_tests::bench_2a_status_of_123_units";
        if env::var("AF_INVENTORY_REGRESSION_CHILD").as_deref() != Ok(name) {
            // `isolated` does not run ignored tests.
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args(["--exact", name, "--ignored", "--nocapture"])
                .env("AF_INVENTORY_REGRESSION_CHILD", name)
                .status();
            assert!(status.unwrap().success());
            return;
        }
        let fixture = Fixture::new();
        fixture.command("systemctl", SHOW);
        let policies: Vec<_> = (0..123)
            .map(|i| policy(format!("unit-{i}"), "required"))
            .collect();

        let started = Instant::now();
        let one_by_one: Vec<_> = policies
            .iter()
            .map(|p| previous_unit_status(&p.unit))
            .collect();
        let sequential = started.elapsed();
        assert_eq!(calls(&fixture).len(), 123);

        let next = std::sync::atomic::AtomicUsize::new(0);
        let started = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some(policy) =
                        policies.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        previous_unit_status(&policy.unit);
                    }
                });
            }
        });
        let four_threads = started.elapsed();
        calls(&fixture);

        clear_service_status_cache();
        let started = Instant::now();
        let grouped = query_systemd_units_batch(&policies);
        let after = started.elapsed();
        let made = calls(&fixture).len();
        assert_eq!(grouped, one_by_one);
        let started = Instant::now();
        query_systemd_units_batch(&policies);
        let cached = started.elapsed();

        println!(
            "status of 123 units: BEFORE {sequential:.2?} (one by one) or {four_threads:.2?} \
             (four threads), 123 calls; AFTER {after:.2?}, {made} calls: {:.1}x or {:.1}x; \
             cached {cached:.2?}",
            sequential.as_secs_f64() / after.as_secs_f64(),
            four_threads.as_secs_f64() / after.as_secs_f64(),
        );
        assert!(after < four_threads);
    }
}
