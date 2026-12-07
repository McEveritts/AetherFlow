use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceGroup {
    Core,
    Active,
    Stopped,
    Other,
    Exception,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TopologyTier {
    Gateway,
    Service,
    Dependency,
}

impl TopologyTier {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Gateway => "Gateway",
            Self::Service => "Overview.servicesTier",
            Self::Dependency => "Dependencies",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Service => "service",
            Self::Dependency => "dependency",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TopologyIconKind {
    Gateway,
    Api,
    Runner,
    Database,
    Media,
    Network,
    Cloud,
    Service,
}

impl TopologyIconKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Api => "api",
            Self::Runner => "runner",
            Self::Database => "database",
            Self::Media => "media",
            Self::Network => "network",
            Self::Cloud => "cloud",
            Self::Service => "service",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TopologyEdgeKind {
    Active,
    Standby,
    Exception,
    TwoWay,
}

impl TopologyEdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Standby => "standby",
            Self::Exception => "exception",
            Self::TwoWay => "two-way",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TopologyColumnHeader {
    pub tier: TopologyTier,
    pub label_key: &'static str,
    /// Left edge X coordinate of the column's cards (matches left-aligned column headers).
    pub x: f64,
    pub y: f64,
    /// Number of cards rendered in this tier.
    pub count: usize,
    /// Total horizontal width spanned by this tier's sub-columns.
    pub span_width: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopologyCardNode {
    pub id: String,
    pub service_id: String,
    pub label: String,
    pub subtitle: String,
    pub details: String,
    pub status: String,
    pub group: ServiceGroup,
    pub tier: TopologyTier,
    pub icon: TopologyIconKind,
    /// Center X coordinate of the card.
    pub x: f64,
    /// Center Y coordinate of the card.
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub outgoing_count: usize,
    pub incoming_count: usize,
    pub signal_bars: u8,
    pub dashed_border: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopologyEdgeRoute {
    pub source: String,
    pub target: String,
    pub label: String,
    pub kind: TopologyEdgeKind,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub path_d: String,
    pub label_x: f64,
    pub label_y: f64,
    pub is_two_way: bool,
    pub has_arrow: bool,
    /// Whether the inline pill badge is shown at rest (false on dense multi-column bus links,
    /// where the pill reveals on hover or search match to avoid label pile-ups).
    pub show_pill: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TieredTopologyLayout {
    pub width: f64,
    pub height: f64,
    pub dense: bool,
    pub columns: Vec<TopologyColumnHeader>,
    pub nodes: Vec<TopologyCardNode>,
    pub edges: Vec<TopologyEdgeRoute>,
}

const GATEWAY_WIDTH: f64 = 196.0;
const GATEWAY_HEIGHT: f64 = 56.0;
const SERVICE_WIDTH: f64 = 228.0;
const SERVICE_HEIGHT: f64 = 72.0;
const DEPENDENCY_WIDTH: f64 = 228.0;
const DEPENDENCY_HEIGHT: f64 = 64.0;

const GATEWAY_PITCH: f64 = 88.0;
const SERVICE_PITCH: f64 = 98.0;
const DEPENDENCY_PITCH: f64 = 92.0;

const GAP_GATEWAY_TO_SERVICE: f64 = 200.0;
const GAP_SERVICE_TO_DEPENDENCY: f64 = 152.0;
const GAP_GATEWAY_TO_DEPENDENCY: f64 = 180.0;

const PAD_X: f64 = 48.0;
const SAME_COL_LEFT_PAD: f64 = 128.0;
const HEADER_Y: f64 = 34.0;
const TOP_CONTENT_Y: f64 = 66.0;
const PAD_BOTTOM: f64 = 44.0;
const MIN_CANVAS_WIDTH: f64 = 720.0;
const MIN_CANVAS_HEIGHT: f64 = 360.0;

/// Threshold above which a tier wraps into a balanced multi-column sub-grid so large
/// deployments (e.g. 20–60+ services) remain legible in a widescreen landscape viewport.
const DENSE_SINGLE_COL_LIMIT: usize = 6;
const DENSE_SERVICE_WIDTH: f64 = 216.0;
const DENSE_SERVICE_HEIGHT: f64 = 64.0;
const DENSE_DEPENDENCY_WIDTH: f64 = 216.0;
const DENSE_DEPENDENCY_HEIGHT: f64 = 64.0;
const DENSE_SUBCOL_GAP: f64 = 20.0;
const DENSE_ROW_GAP: f64 = 28.0;
const DENSE_GATEWAY_PITCH: f64 = 84.0;
const DENSE_SERVICE_PITCH: f64 = DENSE_SERVICE_HEIGHT + DENSE_ROW_GAP;
const DENSE_DEPENDENCY_PITCH: f64 = DENSE_DEPENDENCY_HEIGHT + DENSE_ROW_GAP;
const DENSE_GAP_GATEWAY_TO_SERVICE: f64 = 96.0;
const DENSE_GAP_SERVICE_TO_DEPENDENCY: f64 = 132.0;
const DENSE_GAP_GATEWAY_TO_DEPENDENCY: f64 = 132.0;
const DENSE_PAD_X: f64 = 40.0;
const DENSE_HEADER_Y: f64 = 30.0;
const DENSE_TOP_CONTENT_Y: f64 = 70.0;
const DENSE_PAD_BOTTOM: f64 = 40.0;
const DENSE_TARGET_ASPECT: f64 = 2.40;
const BUS_CORNER_RADIUS: f64 = 8.0;

// Opt-in compact spacing (UI v2 `fit_content` maps that cannot fit at the v1 spacing). Card
// sizes and pitches are unchanged; only the outer side padding and the tier gutters shrink so a
// typical dashboard map (natural width 1010) fits a ~933px canvas at a legible scale, also with a
// classic 10–17px page scrollbar. The v1 constants above stay the default.
const COMPACT_PAD_X: f64 = 24.0;
const COMPACT_GAP_GATEWAY_TO_SERVICE: f64 = 136.0;
const COMPACT_GAP_SERVICE_TO_DEPENDENCY: f64 = 112.0;
const COMPACT_GAP_GATEWAY_TO_DEPENDENCY: f64 = 136.0;
// Dense: the outer inset matches the toolbar's 12px horizontal alignment; Gateway cards slim
// slightly (196 -> 180) under compact dense layouts so total width stays 1010 (floor 933.3).
const COMPACT_DENSE_PAD_X: f64 = 12.0;
const COMPACT_DENSE_GATEWAY_WIDTH: f64 = 180.0;
const COMPACT_DENSE_GAP_GATEWAY_TO_SERVICE: f64 = 48.0;
const COMPACT_DENSE_GAP_SERVICE_TO_DEPENDENCY: f64 = 90.0;
const COMPACT_DENSE_GAP_GATEWAY_TO_DEPENDENCY: f64 = 90.0;
/// Compact dense chips end this far before the target card edge, so the arrowhead (≈7.5px)
/// stays visible and the chip keeps >= 6px clear of the card.
const COMPACT_PILL_TARGET_GAP: f64 = 8.0;
/// Connector badge clearance (9.5px radius + 0.75px half stroke + 6px gap).
const DENSE_CONNECTOR_CLEARANCE: f64 = 9.5 + 0.75 + 6.0;
/// Bus lane offset of standby/two-way/exception rails from the active rail under `fit_content`
/// (`compact || snap_runs`, v1: 3.5), so two 2px rails sharing a lane keep a >= 4px gap.
const COMPACT_BUS_LANE_OFFSET: f64 = 6.0;

/// Opt-in layout options for [`compute_tiered_topology_layout_with`].
/// `Default` reproduces the v1 geometry of [`compute_tiered_topology_layout`] exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TopologyLayoutOptions {
    /// Tighter side padding and tier gutters (same card sizes) for UI v2 fit-content maps,
    /// with wider bus lanes and edge chips anchored before their target card.
    pub compact: bool,
    /// Snap orthogonal bus waypoints to whole units, so 2px straight runs land on whole device
    /// pixels at scale 1 without `shape-rendering: crispEdges` (which also aliases the corners).
    pub snap_runs: bool,
}

/// Horizontal spacing of the tier columns: outer side padding and the gutter between tiers.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TierSpacing {
    pad_x: f64,
    gateway_to_service: f64,
    service_to_dependency: f64,
    gateway_to_dependency: f64,
}

impl TierSpacing {
    fn for_layout(dense: bool, compact: bool) -> Self {
        match (dense, compact) {
            (true, false) => Self {
                pad_x: DENSE_PAD_X,
                gateway_to_service: DENSE_GAP_GATEWAY_TO_SERVICE,
                service_to_dependency: DENSE_GAP_SERVICE_TO_DEPENDENCY,
                gateway_to_dependency: DENSE_GAP_GATEWAY_TO_DEPENDENCY,
            },
            (false, false) => Self {
                pad_x: PAD_X,
                gateway_to_service: GAP_GATEWAY_TO_SERVICE,
                service_to_dependency: GAP_SERVICE_TO_DEPENDENCY,
                gateway_to_dependency: GAP_GATEWAY_TO_DEPENDENCY,
            },
            (true, true) => Self {
                pad_x: COMPACT_DENSE_PAD_X,
                gateway_to_service: COMPACT_DENSE_GAP_GATEWAY_TO_SERVICE,
                service_to_dependency: COMPACT_DENSE_GAP_SERVICE_TO_DEPENDENCY,
                gateway_to_dependency: COMPACT_DENSE_GAP_GATEWAY_TO_DEPENDENCY,
            },
            (false, true) => Self {
                pad_x: COMPACT_PAD_X,
                gateway_to_service: COMPACT_GAP_GATEWAY_TO_SERVICE,
                service_to_dependency: COMPACT_GAP_SERVICE_TO_DEPENDENCY,
                gateway_to_dependency: COMPACT_GAP_GATEWAY_TO_DEPENDENCY,
            },
        }
    }

    fn gap(self, left: TopologyTier, right: TopologyTier) -> f64 {
        match (left, right) {
            (TopologyTier::Gateway, TopologyTier::Service) => self.gateway_to_service,
            (TopologyTier::Service, TopologyTier::Dependency) => self.service_to_dependency,
            _ => self.gateway_to_dependency,
        }
    }
}

fn normalize_slug(slug: &str) -> String {
    slug.to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

pub fn is_core_service(slug: &str) -> bool {
    matches!(
        normalize_slug(slug).as_str(),
        "aetherflowapi"
            | "aetherflowfrontend"
            | "aetherflow"
            | "aetherflowrunner"
            | "runnerdaemon"
            | "apache2"
            | "apache2webserver"
            | "nginx"
    )
}

pub fn is_service_exception(info: &Value) -> bool {
    matches!(
        info["status"].as_str(),
        Some("failed" | "error" | "degraded")
    ) || matches!(
        info["job_status"].as_str(),
        Some("install_failed" | "failed")
    ) || info["last_job"]["status"] == "failed"
        || (info["last_job"]["action"] == "install"
            && info["last_job"]["status"] != "completed"
            && info["last_job"]["error"]
                .as_str()
                .is_some_and(|e| !e.is_empty()))
        || matches!(info["health"].as_str(), Some("degraded" | "unhealthy"))
        || info["degraded_components"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
}

pub fn service_group(slug: &str, info: &Value) -> ServiceGroup {
    if is_service_exception(info) {
        ServiceGroup::Exception
    } else if is_core_service(slug) {
        ServiceGroup::Core
    } else if matches!(info["status"].as_str(), Some("running" | "active")) {
        ServiceGroup::Active
    } else if matches!(
        info["status"].as_str(),
        Some("stopped" | "inactive" | "disabled")
    ) {
        ServiceGroup::Stopped
    } else {
        ServiceGroup::Other
    }
}

pub fn format_service_name(slug: &str) -> String {
    match slug.to_lowercase().as_str() {
        "aetherflow-api" | "aetherflow_api" => "AetherFlow API".into(),
        "aetherflow-frontend" | "aetherflow_frontend" => "AetherFlow Frontend".into(),
        "aetherflow-runner" | "aetherflow_runner" => "AetherFlow Runner".into(),
        "aetherflow" => "AetherFlow Core".into(),
        "apache2" => "Apache Gateway".into(),
        "calibreweb" => "Calibre-Web".into(),
        "qbittorrent" => "qBittorrent".into(),
        "homeassistant" => "Home Assistant".into(),
        "vaultwarden" => "Vaultwarden".into(),
        "wireguard" => "WireGuard".into(),
        "outlinevpn" | "af-outlinevpn" => "Outline VPN".into(),
        "paperless" => "Paperless-ngx".into(),
        "silo" | "af-silo" => "Silo Server".into(),
        _ => slug
            .split(['-', '_'])
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopologyNode {
    pub id: String,
    pub label: String,
    pub group: ServiceGroup,
    pub x: f64,
    pub y: f64,
}

/// Sorted grid seed followed by bounded deterministic repulsion/spring relaxation.
pub fn compute_topology_layout(
    services: &[(String, Value)],
    width: f64,
    height: f64,
) -> Vec<TopologyNode> {
    let width = if width.is_finite() {
        width.max(160.0)
    } else {
        800.0
    };
    let height = if height.is_finite() {
        height.max(120.0)
    } else {
        400.0
    };
    let mut sorted = services.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let columns = ((sorted.len() as f64 * width / height).sqrt().ceil() as usize).max(1);
    let rows = sorted.len().div_ceil(columns).max(1);
    let mut nodes: Vec<_> = sorted
        .iter()
        .enumerate()
        .map(|(i, (id, info))| TopologyNode {
            id: id.clone(),
            label: format_service_name(id),
            group: service_group(id, info),
            x: (i % columns + 1) as f64 * width / (columns + 1) as f64,
            y: (i / columns + 1) as f64 * height / (rows + 1) as f64,
        })
        .collect();
    // Bound work for large service catalogs; all nodes remain available in list mode.
    if nodes.len() <= 200 {
        for _ in 0..48 {
            let mut forces = vec![(0.0, 0.0); nodes.len()];
            for i in 0..nodes.len() {
                for j in i + 1..nodes.len() {
                    let dx = nodes[i].x - nodes[j].x;
                    let dy = nodes[i].y - nodes[j].y;
                    let d2 = (dx * dx + dy * dy).max(1.0);
                    let strength = 1400.0 / d2;
                    forces[i].0 += dx * strength;
                    forces[i].1 += dy * strength;
                    forces[j].0 -= dx * strength;
                    forces[j].1 -= dy * strength;
                }
            }
            for (node, (fx, fy)) in nodes.iter_mut().zip(forces) {
                node.x = (node.x + (fx + (width / 2.0 - node.x) * 0.02) * 0.15)
                    .clamp(60.0, width - 60.0);
                node.y = (node.y + (fy + (height / 2.0 - node.y) * 0.02) * 0.15)
                    .clamp(40.0, height - 40.0);
            }
        }
    }
    nodes
}

fn is_gateway_node(id: &str, service_id: &str, info: &Value) -> bool {
    if info["group"].as_i64() == Some(3) {
        return true;
    }
    for candidate in [id, service_id] {
        let norm = normalize_slug(candidate);
        if matches!(
            norm.as_str(),
            "apache2"
                | "apache2webserver"
                | "nginx"
                | "caddy"
                | "traefik"
                | "haproxy"
                | "gateway"
                | "ingress"
        ) || norm.ends_with("gateway")
            || norm.ends_with("webserver")
        {
            return true;
        }
    }
    false
}

fn is_dependency_node(id: &str, service_id: &str, info: &Value) -> bool {
    if info["group"].as_i64() == Some(2) {
        return true;
    }
    for candidate in [id, service_id] {
        let norm = normalize_slug(candidate);
        if norm.starts_with("sqlite")
            || norm.starts_with("postgres")
            || norm.starts_with("mariadb")
            || norm.starts_with("mysql")
            || norm.starts_with("redis")
            || norm.starts_with("mongo")
            || norm.starts_with("valkey")
            || matches!(
                norm.as_str(),
                "aetherflowrunner" | "runnerdaemon" | "database" | "db"
            )
        {
            return true;
        }
    }
    false
}

fn classify_icon(id: &str, service_id: &str, tier: TopologyTier) -> TopologyIconKind {
    for candidate in [service_id, id] {
        let norm = normalize_slug(candidate);
        if norm.is_empty() {
            continue;
        }
        if matches!(
            norm.as_str(),
            "apache2"
                | "apache2webserver"
                | "nginx"
                | "caddy"
                | "traefik"
                | "haproxy"
                | "gateway"
                | "ingress"
        ) || norm.ends_with("gateway")
            || norm.ends_with("webserver")
        {
            return TopologyIconKind::Gateway;
        }
        if norm.starts_with("sqlite")
            || norm.starts_with("postgres")
            || norm.starts_with("mariadb")
            || norm.starts_with("mysql")
            || norm.starts_with("redis")
            || norm.starts_with("mongo")
            || norm.starts_with("valkey")
            || matches!(norm.as_str(), "database" | "db")
        {
            return TopologyIconKind::Database;
        }
        if matches!(norm.as_str(), "aetherflowrunner" | "runnerdaemon")
            || norm.contains("runner")
            || norm.contains("worker")
        {
            return TopologyIconKind::Runner;
        }
        if matches!(
            norm.as_str(),
            "aetherflowapi" | "aetherflowfrontend" | "aetherflow" | "api"
        ) || norm.ends_with("api")
        {
            return TopologyIconKind::Api;
        }
        if norm.starts_with("jellyfin")
            || norm.starts_with("plex")
            || norm.starts_with("emby")
            || norm.starts_with("sonarr")
            || norm.starts_with("radarr")
            || norm.starts_with("lidarr")
            || norm.starts_with("bazarr")
            || norm.starts_with("prowlarr")
            || norm.starts_with("overseerr")
            || norm.starts_with("jellyseerr")
            || norm.starts_with("navidrome")
            || norm.starts_with("mopidy")
            || norm.starts_with("audiobookshelf")
            || norm.starts_with("immich")
            || norm.starts_with("calibre")
            || norm.starts_with("kavita")
            || norm.starts_with("tautulli")
            || norm.starts_with("silo")
            || norm.starts_with("afsilo")
            || norm.contains("media")
        {
            return TopologyIconKind::Media;
        }
        if norm.starts_with("librespeed")
            || norm.starts_with("wireguard")
            || norm.starts_with("tailscale")
            || norm.starts_with("qbittorrent")
            || norm.starts_with("transmission")
            || norm.starts_with("deluge")
            || norm.starts_with("rtorrent")
            || norm.starts_with("sabnzbd")
            || norm.starts_with("nzbget")
            || norm.starts_with("pihole")
            || norm.starts_with("adguard")
            || norm.starts_with("gluetun")
            || norm.contains("speed")
            || norm.contains("vpn")
            || norm.contains("dns")
        {
            return TopologyIconKind::Network;
        }
        if norm.starts_with("nextcloud")
            || norm.starts_with("owncloud")
            || norm.starts_with("syncthing")
            || norm.starts_with("paperless")
            || norm.starts_with("vaultwarden")
            || norm.starts_with("filebrowser")
            || norm.starts_with("minio")
            || norm.starts_with("restic")
            || norm.starts_with("rclone")
            || norm.contains("cloud")
            || norm.contains("storage")
        {
            return TopologyIconKind::Cloud;
        }
    }
    match tier {
        TopologyTier::Gateway => TopologyIconKind::Gateway,
        TopologyTier::Service | TopologyTier::Dependency => TopologyIconKind::Service,
    }
}

fn is_healthy_status(status: &str) -> bool {
    matches!(
        status.to_lowercase().as_str(),
        "running" | "active" | "healthy" | "ok" | "online"
    )
}

fn compute_signal_bars(info: &Value, group: ServiceGroup, status: &str) -> u8 {
    let status_lower = status.to_lowercase();
    let health_lower = info["health"].as_str().unwrap_or("").to_lowercase();
    let job_failed = matches!(
        info["job_status"].as_str(),
        Some("install_failed" | "failed")
    ) || info["last_job"]["status"] == "failed";

    if matches!(status_lower.as_str(), "failed" | "error")
        || health_lower == "unhealthy"
        || job_failed
    {
        return 1;
    }
    if status_lower == "degraded"
        || health_lower == "degraded"
        || info["degraded_components"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    {
        return 2;
    }
    match group {
        ServiceGroup::Exception => 1,
        ServiceGroup::Stopped => 0,
        ServiceGroup::Core | ServiceGroup::Active | ServiceGroup::Other => {
            if is_healthy_status(&status_lower) {
                4
            } else if matches!(
                status_lower.as_str(),
                "stopped" | "inactive" | "disabled" | "offline"
            ) {
                0
            } else {
                2
            }
        }
    }
}

fn format_card_subtitle(
    tier: TopologyTier,
    details: &str,
    status: &str,
    group: ServiceGroup,
    outgoing_count: usize,
) -> String {
    let clean_details = details.trim();
    let details_useful = !clean_details.is_empty() && !clean_details.eq_ignore_ascii_case(status);
    match tier {
        TopologyTier::Gateway => {
            if details_useful {
                clean_details.to_string()
            } else {
                "Gateway".into()
            }
        }
        TopologyTier::Dependency => {
            if details_useful {
                clean_details.to_string()
            } else if group == ServiceGroup::Exception {
                "Degraded".into()
            } else {
                capitalize_word(status)
            }
        }
        TopologyTier::Service => {
            if outgoing_count == 1 {
                "1 link out".into()
            } else if outgoing_count > 1 {
                format!("{outgoing_count} links out")
            } else if details_useful {
                clean_details
                    .split('|')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(clean_details)
                    .to_string()
            } else {
                "No links out".into()
            }
        }
    }
}

fn capitalize_word(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "Unknown".into();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Unknown".into(),
    }
}

fn extract_port_label(details: &str) -> Option<String> {
    let trimmed = details.trim();
    let rest = trimmed.strip_prefix("Port ")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        Some(format!("Port {digits}"))
    }
}

fn derive_edge_label(
    source: &TopologyCardNode,
    target: &TopologyCardNode,
    kind: TopologyEdgeKind,
    is_two_way: bool,
) -> String {
    if kind == TopologyEdgeKind::Exception {
        let target_status = target.status.to_lowercase();
        let source_status = source.status.to_lowercase();
        if matches!(target_status.as_str(), "failed" | "error")
            || matches!(source_status.as_str(), "failed" | "error")
        {
            return "Failed".into();
        }
        return "Degraded".into();
    }
    if kind == TopologyEdgeKind::Standby {
        if target.group == ServiceGroup::Stopped || source.group == ServiceGroup::Stopped {
            return "Stopped".into();
        }
        return "Standby".into();
    }
    if is_two_way {
        return "Two-way".into();
    }

    let target_norm = normalize_slug(&target.id);
    let target_sid = normalize_slug(&target.service_id);
    if target.icon == TopologyIconKind::Database {
        if target_norm.contains("sqlite") || target_sid.contains("sqlite") {
            return "SQLite".into();
        }
        if target_norm.contains("postgres") || target_sid.contains("postgres") {
            return "Postgres".into();
        }
        if target_norm.contains("redis") || target_sid.contains("redis") {
            return "Redis".into();
        }
        return "Database".into();
    }
    if target.icon == TopologyIconKind::Runner {
        return "Socket".into();
    }
    if source.tier == TopologyTier::Gateway {
        if target.icon == TopologyIconKind::Api || is_core_service(&target.id) {
            return "Core".into();
        }
        if target.details.contains('|') {
            return "HTTPS".into();
        }
        if let Some(port) = extract_port_label(&target.details) {
            return port;
        }
        return "Proxy".into();
    }
    if let Some(port) = extract_port_label(&target.details) {
        return port;
    }
    if target.tier == TopologyTier::Dependency {
        return "Link".into();
    }
    "Direct".into()
}

fn card_dimensions(tier: TopologyTier, dense: bool, compact: bool) -> (f64, f64) {
    if dense {
        match tier {
            TopologyTier::Gateway => (
                if compact {
                    COMPACT_DENSE_GATEWAY_WIDTH
                } else {
                    GATEWAY_WIDTH
                },
                GATEWAY_HEIGHT,
            ),
            TopologyTier::Service => (DENSE_SERVICE_WIDTH, DENSE_SERVICE_HEIGHT),
            TopologyTier::Dependency => (DENSE_DEPENDENCY_WIDTH, DENSE_DEPENDENCY_HEIGHT),
        }
    } else {
        match tier {
            TopologyTier::Gateway => (GATEWAY_WIDTH, GATEWAY_HEIGHT),
            TopologyTier::Service => (SERVICE_WIDTH, SERVICE_HEIGHT),
            TopologyTier::Dependency => (DEPENDENCY_WIDTH, DEPENDENCY_HEIGHT),
        }
    }
}

fn tier_pitch(tier: TopologyTier, dense: bool) -> f64 {
    if dense {
        match tier {
            TopologyTier::Gateway => DENSE_GATEWAY_PITCH,
            TopologyTier::Service => DENSE_SERVICE_PITCH,
            TopologyTier::Dependency => DENSE_DEPENDENCY_PITCH,
        }
    } else {
        match tier {
            TopologyTier::Gateway => GATEWAY_PITCH,
            TopologyTier::Service => SERVICE_PITCH,
            TopologyTier::Dependency => DEPENDENCY_PITCH,
        }
    }
}

fn choose_subcolumns(
    count: usize,
    fixed_other_width: f64,
    card_w: f64,
    card_h: f64,
    subcol_gap: f64,
    row_pitch: f64,
) -> usize {
    if count <= DENSE_SINGLE_COL_LIMIT {
        return 1;
    }
    let max_cols = (((count as f64).sqrt().ceil() as usize) + 2)
        .clamp(2, 8)
        .min(count);
    let mut best_cols = 2usize;
    let mut best_err = f64::INFINITY;
    for cols in 2..=max_cols {
        let rows = count.div_ceil(cols);
        let tier_w = cols as f64 * card_w + (cols - 1) as f64 * subcol_gap;
        let tier_h = (rows - 1) as f64 * row_pitch + card_h;
        let total_w = fixed_other_width + tier_w + 2.0 * DENSE_PAD_X;
        let total_h = DENSE_TOP_CONTENT_Y + tier_h + DENSE_PAD_BOTTOM;
        let aspect = total_w / total_h.max(1.0);
        let err = (aspect / DENSE_TARGET_ASPECT).ln().abs();
        if err < best_err {
            best_err = err;
            best_cols = cols;
        }
    }
    best_cols
}

fn rounded_orthogonal_path(raw_points: &[(f64, f64)], radius: f64) -> String {
    // Collapse near-duplicate and collinear points for crisp, artifact-free corners.
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(raw_points.len());
    for &(x, y) in raw_points {
        let p = (round1(x), round1(y));
        if let Some(&last) = pts.last() {
            if (p.0 - last.0).abs() < 0.5 && (p.1 - last.1).abs() < 0.5 {
                continue;
            }
        }
        pts.push(p);
    }
    let mut simplified: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for p in pts {
        while simplified.len() >= 2 {
            let a = simplified[simplified.len() - 2];
            let b = simplified[simplified.len() - 1];
            let same_x = (a.0 - b.0).abs() < 0.5 && (b.0 - p.0).abs() < 0.5;
            let same_y = (a.1 - b.1).abs() < 0.5 && (b.1 - p.1).abs() < 0.5;
            if same_x || same_y {
                simplified.pop();
            } else {
                break;
            }
        }
        simplified.push(p);
    }

    if simplified.len() < 2 {
        return String::new();
    }
    if simplified.len() == 2 {
        let (x1, y1) = simplified[0];
        let (x2, y2) = simplified[1];
        let mx = round1((x1 + x2) / 2.0);
        return format!("M {x1},{y1} C {mx},{y1} {mx},{y2} {x2},{y2}");
    }

    // Standard circular quarter-arc cubic Bézier handle factor.
    const KAPPA: f64 = 0.552_284_75;
    let mut d = format!("M {},{}", simplified[0].0, simplified[0].1);
    for i in 1..(simplified.len() - 1) {
        let prev = simplified[i - 1];
        let curr = simplified[i];
        let next = simplified[i + 1];
        let dx1 = curr.0 - prev.0;
        let dy1 = curr.1 - prev.1;
        let len1 = dx1.hypot(dy1);
        let dx2 = next.0 - curr.0;
        let dy2 = next.1 - curr.1;
        let len2 = dx2.hypot(dy2);
        if len1 < 0.5 || len2 < 0.5 {
            d.push_str(&format!(" L {},{}", curr.0, curr.1));
            continue;
        }
        let r = radius.min(len1 * 0.45).min(len2 * 0.45);
        let ux1 = dx1 / len1;
        let uy1 = dy1 / len1;
        let ux2 = dx2 / len2;
        let uy2 = dy2 / len2;

        let ax = round1(curr.0 - ux1 * r);
        let ay = round1(curr.1 - uy1 * r);
        let bx = round1(curr.0 + ux2 * r);
        let by = round1(curr.1 + uy2 * r);
        let c1x = round1(ax + ux1 * r * KAPPA);
        let c1y = round1(ay + uy1 * r * KAPPA);
        let c2x = round1(bx - ux2 * r * KAPPA);
        let c2y = round1(by - uy2 * r * KAPPA);

        d.push_str(&format!(" L {ax},{ay} C {c1x},{c1y} {c2x},{c2y} {bx},{by}"));
    }
    let last = simplified[simplified.len() - 1];
    d.push_str(&format!(" L {},{}", last.0, last.1));
    d
}

fn edge_draw_priority(kind: TopologyEdgeKind) -> u8 {
    match kind {
        TopologyEdgeKind::Standby => 0,
        TopologyEdgeKind::Active => 1,
        TopologyEdgeKind::TwoWay => 2,
        TopologyEdgeKind::Exception => 3,
    }
}

fn bus_lane_offsets(kind: TopologyEdgeKind, wide_lanes: bool) -> (f64, f64) {
    // Separate exception and standby rails slightly from the primary active bus so
    // broken (red dashed) or standby paths are never occluded beneath green active rails.
    let lane = if wide_lanes {
        COMPACT_BUS_LANE_OFFSET
    } else {
        3.5
    };
    match kind {
        TopologyEdgeKind::Active => (0.0, 0.0),
        TopologyEdgeKind::Standby => (-lane, -lane),
        TopologyEdgeKind::TwoWay => (-lane, -lane),
        TopologyEdgeKind::Exception => (lane, lane),
    }
}

/// Snaps orthogonal waypoints to whole units when `snap` is set (UI v2 fit layouts).
fn snap_waypoints(points: &[(f64, f64)], snap: bool) -> Vec<(f64, f64)> {
    if snap {
        points
            .iter()
            .map(|&(x, y)| (x.round(), y.round()))
            .collect()
    } else {
        points.to_vec()
    }
}

/// Width of a UI v2 (`fit_content`) edge chip: 11px Inter text plus 8px side padding. Wide
/// (CJK) glyphs count as a full em. Calibrated at or above the rendered width.
pub fn compact_edge_pill_width(label: &str) -> f64 {
    let text: f64 = label
        .chars()
        .map(|ch| if u32::from(ch) >= 0x2E80 { 11.5 } else { 6.4 })
        .sum();
    (text + 16.0).max(36.0)
}

/// Parameter `t` where a monotonic cubic Bézier's x reaches `x` (bisection).
fn cubic_bezier_t_at_x(x0: f64, x1: f64, x2: f64, x3: f64, x: f64) -> f64 {
    let increasing = x3 >= x0;
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        let at = cubic_bezier_point(x0, x1, x2, x3, mid);
        if (at < x) == increasing {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

fn cubic_bezier_point(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

/// Y coordinate on an adjacent S-curve Bézier (`cx1 = x1 + 0.42*dx`,
/// `cx2 = x1 + 0.48*dx`) at horizontal coordinate `x`.
pub fn adjacent_edge_y_at_x(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let dx = x2 - x1;
    let cx1 = round1(x1 + dx * 0.42);
    let cx2 = round1(x1 + dx * 0.48);
    let t = cubic_bezier_t_at_x(x1, cx1, cx2, x2, x);
    round1(cubic_bezier_point(y1, y1, y2, y2, t))
}

fn estimate_pill_width(label: &str) -> f64 {
    ((label.chars().count() as f64) * 7.6 + 24.0).max(58.0)
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

struct CanonicalEdge {
    source: String,
    target: String,
    is_two_way: bool,
    same_column: bool,
}

/// Deterministic, link-aware 3-tier left-to-right column layout inspired by T3 Code's Environments Map.
/// Small tiers (<= 6 cards) stay single-column with classic fanned Bézier S-curves; larger tiers
/// automatically wrap into a landscape multi-column grid with zero-crossing rounded corridor buses.
pub fn compute_tiered_topology_layout(
    services: &[(String, Value)],
    links: &[(String, String)],
) -> TieredTopologyLayout {
    compute_tiered_topology_layout_with(services, links, TopologyLayoutOptions::default())
}

/// [`compute_tiered_topology_layout`] with opt-in [`TopologyLayoutOptions`]; the default
/// options produce byte-identical output.
pub fn compute_tiered_topology_layout_with(
    services: &[(String, Value)],
    links: &[(String, String)],
    options: TopologyLayoutOptions,
) -> TieredTopologyLayout {
    if services.is_empty() {
        return TieredTopologyLayout {
            width: MIN_CANVAS_WIDTH,
            height: MIN_CANVAS_HEIGHT,
            dense: false,
            columns: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
        };
    }

    // Deduplicate and order services deterministically so output is strictly order-independent.
    let mut service_map: BTreeMap<String, Value> = BTreeMap::new();
    for (id, info) in services {
        service_map
            .entry(id.clone())
            .or_insert_with(|| info.clone());
    }

    // Filter and deduplicate links (ignore self-loops and missing endpoints).
    let mut directed_links: BTreeSet<(String, String)> = BTreeSet::new();
    for (src, dst) in links {
        if src != dst && service_map.contains_key(src) && service_map.contains_key(dst) {
            directed_links.insert((src.clone(), dst.clone()));
        }
    }

    let mut incoming: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut outgoing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in service_map.keys() {
        incoming.insert(id.clone(), Vec::new());
        outgoing.insert(id.clone(), Vec::new());
    }
    for (src, dst) in &directed_links {
        if let Some(list) = outgoing.get_mut(src) {
            list.push(dst.clone());
        }
        if let Some(list) = incoming.get_mut(dst) {
            list.push(src.clone());
        }
    }

    // Step 1: Assign tiers deterministically.
    let mut tiers: BTreeMap<String, TopologyTier> = BTreeMap::new();
    let mut has_explicit_gateway = false;
    for (id, info) in &service_map {
        let sid = info["service_id"].as_str().unwrap_or(id.as_str());
        if is_gateway_node(id, sid, info) {
            tiers.insert(id.clone(), TopologyTier::Gateway);
            has_explicit_gateway = true;
        }
    }
    if !has_explicit_gateway && !directed_links.is_empty() {
        for (id, info) in &service_map {
            let sid = info["service_id"].as_str().unwrap_or(id.as_str());
            let in_deg = incoming.get(id).map_or(0, Vec::len);
            let out_deg = outgoing.get(id).map_or(0, Vec::len);
            if out_deg > 0 && in_deg == 0 && !is_dependency_node(id, sid, info) {
                tiers.insert(id.clone(), TopologyTier::Gateway);
            }
        }
    }
    for (id, info) in &service_map {
        if tiers.contains_key(id) {
            continue;
        }
        let sid = info["service_id"].as_str().unwrap_or(id.as_str());
        if is_dependency_node(id, sid, info) {
            tiers.insert(id.clone(), TopologyTier::Dependency);
        } else {
            tiers.insert(id.clone(), TopologyTier::Service);
        }
    }

    // Promote downstream leaf nodes fed by Tier 1 (not directly by Gateway) into Dependency.
    let mut promoted_deps = Vec::new();
    for (id, &tier) in &tiers {
        if tier != TopologyTier::Service {
            continue;
        }
        let in_list = &incoming[id];
        let out_deg = outgoing[id].len();
        if !in_list.is_empty()
            && out_deg == 0
            && in_list
                .iter()
                .all(|src| tiers.get(src) == Some(&TopologyTier::Service))
        {
            promoted_deps.push(id.clone());
        }
    }
    for id in promoted_deps {
        tiers.insert(id, TopologyTier::Dependency);
    }

    // Count nodes per tier up front so we know whether any tier needs dense multi-column wrapping.
    let mut gateway_count = 0usize;
    let mut service_count = 0usize;
    let mut dependency_count = 0usize;
    for &tier in tiers.values() {
        match tier {
            TopologyTier::Gateway => gateway_count += 1,
            TopologyTier::Service => service_count += 1,
            TopologyTier::Dependency => dependency_count += 1,
        }
    }
    let dense = gateway_count > DENSE_SINGLE_COL_LIMIT
        || service_count > DENSE_SINGLE_COL_LIMIT
        || dependency_count > DENSE_SINGLE_COL_LIMIT;

    // Build initial card metadata (positions populated below).
    let mut cards: BTreeMap<String, TopologyCardNode> = BTreeMap::new();
    for (id, info) in &service_map {
        let tier = tiers[id];
        let service_id = info["service_id"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id.as_str())
            .to_string();
        let label = format_service_name(id);
        let details = info["details"].as_str().unwrap_or("").trim().to_string();
        let status_raw = info["status"].as_str().unwrap_or("").trim();
        let status = if status_raw.is_empty() {
            "unknown".to_string()
        } else {
            status_raw.to_string()
        };
        let group = service_group(id, info);
        let icon = classify_icon(id, &service_id, tier);
        let outgoing_count = outgoing[id].len();
        let incoming_count = incoming[id].len();
        let signal_bars = compute_signal_bars(info, group, &status);
        let dashed_border = tier == TopologyTier::Dependency
            && (group == ServiceGroup::Stopped
                || group == ServiceGroup::Exception
                || group == ServiceGroup::Other
                || !is_healthy_status(&status));
        let subtitle = format_card_subtitle(tier, &details, &status, group, outgoing_count);
        let (width, height) = card_dimensions(tier, dense, options.compact);

        cards.insert(
            id.clone(),
            TopologyCardNode {
                id: id.clone(),
                service_id,
                label,
                subtitle,
                details,
                status,
                group,
                tier,
                icon,
                x: 0.0,
                y: 0.0,
                width,
                height,
                outgoing_count,
                incoming_count,
                signal_bars,
                dashed_border,
            },
        );
    }

    // Group node IDs per tier.
    let mut gateway_ids: Vec<String> = Vec::new();
    let mut service_ids: Vec<String> = Vec::new();
    let mut dependency_ids: Vec<String> = Vec::new();
    for (id, card) in &cards {
        match card.tier {
            TopologyTier::Gateway => gateway_ids.push(id.clone()),
            TopologyTier::Service => service_ids.push(id.clone()),
            TopologyTier::Dependency => dependency_ids.push(id.clone()),
        }
    }

    // Order Tier 1 (Service) first: nodes linking out to Dependencies or peers sit near the top,
    // followed by Core, connected services, and isolated services, tie-broken lexicographically.
    service_ids.sort_by(|a, b| {
        let dep_out_a = outgoing[a]
            .iter()
            .filter(|t| tiers.get(*t) == Some(&TopologyTier::Dependency))
            .count();
        let dep_out_b = outgoing[b]
            .iter()
            .filter(|t| tiers.get(*t) == Some(&TopologyTier::Dependency))
            .count();
        let out_a = outgoing[a].len();
        let out_b = outgoing[b].len();
        let core_a = is_core_service(a);
        let core_b = is_core_service(b);
        let conn_a = (incoming[a].len() + out_a) > 0;
        let conn_b = (incoming[b].len() + out_b) > 0;
        dep_out_b
            .cmp(&dep_out_a)
            .then_with(|| out_b.cmp(&out_a))
            .then_with(|| core_b.cmp(&core_a))
            .then_with(|| conn_b.cmp(&conn_a))
            .then_with(|| cards[a].label.cmp(&cards[b].label))
            .then_with(|| a.cmp(b))
    });

    let service_rank: BTreeMap<String, usize> = service_ids
        .iter()
        .enumerate()
        .map(|(idx, id)| (id.clone(), idx))
        .collect();

    // Order Gateway and Dependency columns by barycenter of their Tier 1 neighbors to avoid crossings.
    gateway_ids.sort_by(|a, b| {
        let avg_a = average_rank(&outgoing[a], &service_rank);
        let avg_b = average_rank(&outgoing[b], &service_rank);
        avg_a
            .total_cmp(&avg_b)
            .then_with(|| cards[a].label.cmp(&cards[b].label))
            .then_with(|| a.cmp(b))
    });
    dependency_ids.sort_by(|a, b| {
        let avg_a = average_rank(&incoming[a], &service_rank);
        let avg_b = average_rank(&incoming[b], &service_rank);
        avg_a
            .total_cmp(&avg_b)
            .then_with(|| cards[a].label.cmp(&cards[b].label))
            .then_with(|| a.cmp(b))
    });

    // Determine active columns (collapse completely empty tiers).
    let mut active_tiers: Vec<(TopologyTier, Vec<String>)> = Vec::new();
    if !gateway_ids.is_empty() {
        active_tiers.push((TopologyTier::Gateway, gateway_ids));
    }
    if !service_ids.is_empty() {
        active_tiers.push((TopologyTier::Service, service_ids));
    }
    if !dependency_ids.is_empty() {
        active_tiers.push((TopologyTier::Dependency, dependency_ids));
    }

    // Choose sub-column count per active tier so large tiers wrap into a balanced landscape grid.
    let mut tier_subcols: BTreeMap<TopologyTier, usize> = BTreeMap::new();
    let has_gateway = active_tiers
        .iter()
        .any(|(t, _)| *t == TopologyTier::Gateway);
    let has_service = active_tiers
        .iter()
        .any(|(t, _)| *t == TopologyTier::Service);
    let has_dependency = active_tiers
        .iter()
        .any(|(t, _)| *t == TopologyTier::Dependency);

    for (tier, ids) in &active_tiers {
        if !dense || ids.len() <= DENSE_SINGLE_COL_LIMIT {
            tier_subcols.insert(*tier, 1);
            continue;
        }
        let (card_w, card_h) = card_dimensions(*tier, true, false);
        let pitch = tier_pitch(*tier, true);
        let fixed_other_width = match tier {
            TopologyTier::Service => {
                let mut w = 0.0;
                if has_gateway {
                    w += GATEWAY_WIDTH + DENSE_GAP_GATEWAY_TO_SERVICE;
                }
                if has_dependency {
                    w += DENSE_DEPENDENCY_WIDTH + DENSE_GAP_SERVICE_TO_DEPENDENCY;
                }
                w
            }
            TopologyTier::Gateway => {
                let mut w = 0.0;
                if has_service {
                    w += DENSE_SERVICE_WIDTH + DENSE_GAP_GATEWAY_TO_SERVICE;
                }
                if has_dependency {
                    w += DENSE_DEPENDENCY_WIDTH + DENSE_GAP_SERVICE_TO_DEPENDENCY;
                }
                w
            }
            TopologyTier::Dependency => {
                let mut w = 0.0;
                if has_gateway {
                    w += GATEWAY_WIDTH + DENSE_GAP_GATEWAY_TO_SERVICE;
                }
                if has_service {
                    w += DENSE_SERVICE_WIDTH + DENSE_GAP_SERVICE_TO_DEPENDENCY;
                }
                w
            }
        };
        let cols = choose_subcolumns(
            ids.len(),
            fixed_other_width,
            card_w,
            card_h,
            DENSE_SUBCOL_GAP,
            pitch,
        );
        tier_subcols.insert(*tier, cols);
    }

    let spacing = TierSpacing::for_layout(dense, options.compact);
    let pad_x = spacing.pad_x;
    let top_content_y = if dense {
        DENSE_TOP_CONTENT_Y
    } else {
        TOP_CONTENT_Y
    };
    let pad_bottom = if dense { DENSE_PAD_BOTTOM } else { PAD_BOTTOM };
    let base_header_y = if dense { DENSE_HEADER_Y } else { HEADER_Y };

    // Check whether the leftmost single-column active tier has same-column edges so we reserve U-curve room.
    let leftmost_tier = active_tiers[0].0;
    let leftmost_has_same_col_edge = tier_subcols[&leftmost_tier] == 1
        && directed_links
            .iter()
            .any(|(s, t)| tiers[s] == leftmost_tier && tiers[t] == leftmost_tier);
    let left_pad = if leftmost_has_same_col_edge {
        SAME_COL_LEFT_PAD
    } else {
        pad_x
    };

    // Compute horizontal X geometry for each active tier (spanning 1 or more sub-columns).
    let mut tier_left_x: BTreeMap<TopologyTier, f64> = BTreeMap::new();
    let mut tier_right_x: BTreeMap<TopologyTier, f64> = BTreeMap::new();
    let mut tier_span_width: BTreeMap<TopologyTier, f64> = BTreeMap::new();
    let mut cursor_x = left_pad;
    let mut prev_tier: Option<TopologyTier> = None;
    for (tier, _) in &active_tiers {
        if let Some(prev) = prev_tier {
            cursor_x += spacing.gap(prev, *tier);
        }
        let (card_w, _) = card_dimensions(*tier, dense, options.compact);
        let subcols = tier_subcols[tier];
        let span_w = if subcols <= 1 {
            card_w
        } else {
            subcols as f64 * card_w + (subcols - 1) as f64 * DENSE_SUBCOL_GAP
        };
        tier_left_x.insert(*tier, cursor_x);
        tier_right_x.insert(*tier, cursor_x + span_w);
        tier_span_width.insert(*tier, span_w);
        cursor_x += span_w;
        prev_tier = Some(*tier);
    }
    let natural_width = cursor_x + pad_x;

    // Compute vertical spans per active tier and tallest span.
    let mut max_span: f64 = 0.0;
    for (tier, ids) in &active_tiers {
        let (_, card_h) = card_dimensions(*tier, dense, options.compact);
        let pitch = tier_pitch(*tier, dense);
        let subcols = tier_subcols[tier].max(1);
        let rows = ids.len().div_ceil(subcols);
        let span = if rows == 0 {
            0.0
        } else {
            (rows - 1) as f64 * pitch + card_h
        };
        max_span = max_span.max(span);
    }

    // Track (row, col) inside each node's tier grid for clean corridor routing.
    let mut node_grid_pos: BTreeMap<String, (usize, usize)> = BTreeMap::new();

    // Place Tier 1 (Service) first as vertical reference.
    if let Some((_, ids)) = active_tiers
        .iter_mut()
        .find(|(tier, _)| *tier == TopologyTier::Service)
    {
        let (card_w, card_h) = card_dimensions(TopologyTier::Service, dense, options.compact);
        let pitch = tier_pitch(TopologyTier::Service, dense);
        let subcols = tier_subcols[&TopologyTier::Service];
        let rows = ids.len().div_ceil(subcols).max(1);
        let span = (rows - 1) as f64 * pitch + card_h;
        let top_y = top_content_y + (max_span - span) / 2.0;
        let left_x = tier_left_x[&TopologyTier::Service];

        if subcols <= 1 {
            let cx = left_x + card_w / 2.0;
            for (idx, id) in ids.iter().enumerate() {
                if let Some(card) = cards.get_mut(id) {
                    card.x = cx;
                    card.y = top_y + card_h / 2.0 + idx as f64 * pitch;
                    node_grid_pos.insert(id.clone(), (idx, 0));
                }
            }
        } else {
            // In multi-column mode, place Services that feed Dependencies into the rightmost
            // sub-column(s) so Service -> Dependency links travel unobstructed across the gap.
            // Remaining connected services fill top rows (Core & Exceptions first for fast triage),
            // followed by standalone services at the bottom.
            let mut dep_linked: Vec<String> = Vec::new();
            let mut connected: Vec<String> = Vec::new();
            let mut standalone: Vec<String> = Vec::new();

            for id in ids.iter() {
                let feeds_dep = outgoing[id]
                    .iter()
                    .any(|t| tiers.get(t) == Some(&TopologyTier::Dependency));
                if feeds_dep {
                    dep_linked.push(id.clone());
                } else if !incoming[id].is_empty() || !outgoing[id].is_empty() {
                    connected.push(id.clone());
                } else {
                    standalone.push(id.clone());
                }
            }

            let dense_sort = |a: &String, b: &String| {
                let core_a = is_core_service(a);
                let core_b = is_core_service(b);
                let exc_a = cards[a].group == ServiceGroup::Exception;
                let exc_b = cards[b].group == ServiceGroup::Exception;
                let stopped_a = cards[a].group == ServiceGroup::Stopped;
                let stopped_b = cards[b].group == ServiceGroup::Stopped;
                core_b
                    .cmp(&core_a)
                    .then_with(|| exc_b.cmp(&exc_a))
                    .then_with(|| stopped_a.cmp(&stopped_b))
                    .then_with(|| cards[a].label.cmp(&cards[b].label))
                    .then_with(|| a.cmp(b))
            };
            connected.sort_by(&dense_sort);
            standalone.sort_by(&dense_sort);

            let mut grid: Vec<Vec<Option<String>>> = vec![vec![None; subcols]; rows];

            // Assign dep_linked to rightmost columns (col = subcols - 1, then subcols - 2, ...).
            let mut dep_iter = dep_linked.into_iter();
            'dep_fill: for col in (0..subcols).rev() {
                for grid_row in &mut grid {
                    let Some(id) = dep_iter.next() else {
                        break 'dep_fill;
                    };
                    grid_row[col] = Some(id);
                }
            }

            // Fill remaining slots row-by-row left-to-right with connected, then standalone.
            let mut rest_iter = connected.into_iter().chain(standalone);
            'rest_fill: for grid_row in &mut grid {
                for slot in grid_row.iter_mut() {
                    if slot.is_some() {
                        continue;
                    }
                    let Some(id) = rest_iter.next() else {
                        break 'rest_fill;
                    };
                    *slot = Some(id);
                }
            }

            let col_pitch = card_w + DENSE_SUBCOL_GAP;
            let mut visual_order: Vec<String> = Vec::with_capacity(ids.len());
            for (row, grid_row) in grid.into_iter().enumerate() {
                for (col, slot) in grid_row.into_iter().enumerate() {
                    if let Some(id) = slot {
                        if let Some(card) = cards.get_mut(&id) {
                            card.x = left_x + card_w / 2.0 + col as f64 * col_pitch;
                            card.y = top_y + card_h / 2.0 + row as f64 * pitch;
                            node_grid_pos.insert(id.clone(), (row, col));
                        }
                        visual_order.push(id);
                    }
                }
            }
            *ids = visual_order;
        }
    }

    // Place Tier 0 (Gateway): vertically centered against connected Service targets in dense mode,
    // or against the tallest column in single-column mode.
    if let Some((_, ids)) = active_tiers
        .iter()
        .find(|(tier, _)| *tier == TopologyTier::Gateway)
    {
        let (card_w, card_h) = card_dimensions(TopologyTier::Gateway, dense, options.compact);
        let pitch = tier_pitch(TopologyTier::Gateway, dense);
        let subcols = tier_subcols[&TopologyTier::Gateway];
        let rows = ids.len().div_ceil(subcols).max(1);
        let span = (rows - 1) as f64 * pitch + card_h;
        let top_y = if dense && subcols <= 1 {
            let target_ys: Vec<f64> = ids
                .iter()
                .flat_map(|id| outgoing[id].iter())
                .filter_map(|dst| cards.get(dst).map(|c| c.y))
                .collect();
            if !target_ys.is_empty() {
                let min_ty = target_ys.iter().copied().fold(f64::INFINITY, f64::min);
                let max_ty = target_ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let mid_ty = (min_ty + max_ty) / 2.0;
                let ideal_top = mid_ty - span / 2.0;
                let min_top = top_content_y;
                let max_top = (top_content_y + max_span - span).max(min_top);
                ideal_top.clamp(min_top, max_top)
            } else {
                top_content_y + (max_span - span) / 2.0
            }
        } else {
            top_content_y + (max_span - span) / 2.0
        };
        let left_x = tier_left_x[&TopologyTier::Gateway];
        let col_pitch = card_w + DENSE_SUBCOL_GAP;
        for (idx, id) in ids.iter().enumerate() {
            let row = idx / subcols;
            let col = idx % subcols;
            if let Some(card) = cards.get_mut(id) {
                card.x = left_x + card_w / 2.0 + col as f64 * col_pitch;
                card.y = top_y + card_h / 2.0 + row as f64 * pitch;
                node_grid_pos.insert(id.clone(), (row, col));
            }
        }
    }

    // Place Tier 2 (Dependency): align to the mean Y of incoming Tier 1 parents when connected,
    // mirroring T3 Code's horizontal alignment of Linked machines with their parent Environment.
    if let Some((_, ids)) = active_tiers
        .iter()
        .find(|(tier, _)| *tier == TopologyTier::Dependency)
    {
        let (card_w, card_h) = card_dimensions(TopologyTier::Dependency, dense, options.compact);
        let pitch = tier_pitch(TopologyTier::Dependency, dense);
        let subcols = tier_subcols[&TopologyTier::Dependency];
        let rows = ids.len().div_ceil(subcols).max(1);
        let span = (rows - 1) as f64 * pitch + card_h;
        let parent_ys: Vec<f64> = ids
            .iter()
            .flat_map(|id| incoming[id].iter())
            .filter(|src| tiers.get(*src) == Some(&TopologyTier::Service))
            .filter_map(|src| cards.get(src).map(|c| c.y))
            .collect();
        let top_y = if !parent_ys.is_empty() {
            let mean_parent_y = parent_ys.iter().sum::<f64>() / parent_ys.len() as f64;
            let ideal_top = mean_parent_y - span / 2.0;
            let min_top = top_content_y;
            let max_top = (top_content_y + max_span - span).max(min_top);
            ideal_top.clamp(min_top, max_top)
        } else {
            top_content_y + (max_span - span) / 2.0
        };
        let left_x = tier_left_x[&TopologyTier::Dependency];
        let col_pitch = card_w + DENSE_SUBCOL_GAP;
        for (idx, id) in ids.iter().enumerate() {
            let row = idx / subcols;
            let col = idx % subcols;
            if let Some(card) = cards.get_mut(id) {
                card.x = left_x + card_w / 2.0 + col as f64 * col_pitch;
                card.y = top_y + card_h / 2.0 + row as f64 * pitch;
                node_grid_pos.insert(id.clone(), (row, col));
            }
        }
    }

    // Compute final canvas bounds and center smaller topologies cleanly.
    let max_card_bottom = cards
        .values()
        .map(|c| c.y + c.height / 2.0)
        .fold(top_content_y, f64::max);
    let natural_height = max_card_bottom + pad_bottom;

    let width = natural_width.max(MIN_CANVAS_WIDTH);
    let height = natural_height.max(MIN_CANVAS_HEIGHT);
    let offset_x = ((width - natural_width) / 2.0).max(0.0);
    let offset_y = ((height - natural_height) / 2.0).max(0.0);

    for card in cards.values_mut() {
        card.x = round1(card.x + offset_x);
        card.y = round1(card.y + offset_y);
    }

    let min_card_top = cards
        .values()
        .map(|c| c.y - c.height / 2.0)
        .fold(f64::INFINITY, f64::min);
    let header_clearance = if dense { 34.0 } else { 26.0 };
    let header_y = if min_card_top.is_finite() {
        round1((min_card_top - header_clearance).max(base_header_y))
    } else {
        base_header_y
    };

    let columns: Vec<TopologyColumnHeader> = active_tiers
        .iter()
        .map(|(tier, ids)| TopologyColumnHeader {
            tier: *tier,
            label_key: tier.label_key(),
            x: round1(tier_left_x[tier] + offset_x),
            y: header_y,
            count: ids.len(),
            span_width: round1(tier_span_width[tier]),
        })
        .collect();

    // Canonicalize edges: collapse bidirectional pairs (A->B and B->A) into a single TwoWay edge.
    let mut visited_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut canonical_edges: Vec<CanonicalEdge> = Vec::new();
    for (src, dst) in &directed_links {
        let pair_key = if src < dst {
            (src.clone(), dst.clone())
        } else {
            (dst.clone(), src.clone())
        };
        if !visited_pairs.insert(pair_key) {
            continue;
        }
        let has_reverse = directed_links.contains(&(dst.clone(), src.clone()));
        let same_column = cards[src].tier == cards[dst].tier;
        let (ordered_src, ordered_dst) = if same_column {
            // Top-left card first so same-tier curves orient deterministically.
            if cards[src].y < cards[dst].y
                || ((cards[src].y - cards[dst].y).abs() < f64::EPSILON
                    && (cards[src].x < cards[dst].x
                        || ((cards[src].x - cards[dst].x).abs() < f64::EPSILON && src < dst)))
            {
                (src.clone(), dst.clone())
            } else {
                (dst.clone(), src.clone())
            }
        } else if has_reverse {
            // Leftmost tier first for cross-column bidirectional links.
            if cards[src].tier <= cards[dst].tier {
                (src.clone(), dst.clone())
            } else {
                (dst.clone(), src.clone())
            }
        } else {
            (src.clone(), dst.clone())
        };
        canonical_edges.push(CanonicalEdge {
            source: ordered_src,
            target: ordered_dst,
            is_two_way: has_reverse || same_column,
            same_column,
        });
    }

    // Sort canonical edges deterministically by source tier, source Y, target Y, target X, then IDs.
    canonical_edges.sort_by(|a, b| {
        let sa = &cards[&a.source];
        let sb = &cards[&b.source];
        let ta = &cards[&a.target];
        let tb = &cards[&b.target];
        sa.tier
            .cmp(&sb.tier)
            .then_with(|| sa.y.total_cmp(&sb.y))
            .then_with(|| ta.y.total_cmp(&tb.y))
            .then_with(|| ta.x.total_cmp(&tb.x))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });

    // Compute per-node outgoing and incoming port orderings for cross-column edges.
    let mut out_ports: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut in_ports: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, edge) in canonical_edges.iter().enumerate() {
        if !edge.same_column {
            out_ports.entry(edge.source.clone()).or_default().push(idx);
            in_ports.entry(edge.target.clone()).or_default().push(idx);
        }
    }
    for indices in out_ports.values_mut() {
        indices.sort_by(|&i, &j| {
            let ti = &cards[&canonical_edges[i].target];
            let tj = &cards[&canonical_edges[j].target];
            ti.y.total_cmp(&tj.y)
                .then_with(|| ti.x.total_cmp(&tj.x))
                .then_with(|| canonical_edges[i].target.cmp(&canonical_edges[j].target))
        });
    }
    for indices in in_ports.values_mut() {
        indices.sort_by(|&i, &j| {
            let si = &cards[&canonical_edges[i].source];
            let sj = &cards[&canonical_edges[j].source];
            si.y.total_cmp(&sj.y)
                .then_with(|| si.x.total_cmp(&sj.x))
                .then_with(|| canonical_edges[i].source.cmp(&canonical_edges[j].source))
        });
    }

    // Track Gateway index order for deterministic multi-gateway spine offsets.
    let gateway_order: BTreeMap<String, usize> = active_tiers
        .iter()
        .find(|(t, _)| *t == TopologyTier::Gateway)
        .map(|(_, ids)| {
            ids.iter()
                .enumerate()
                .map(|(i, id)| (id.clone(), i))
                .collect()
        })
        .unwrap_or_default();

    // Route edges: classic smooth cubic Bézier S-curves in single-column mode;
    // zero-card-crossing rounded corridor buses for multi-column grids in dense mode.
    let mut same_col_slot: BTreeMap<TopologyTier, usize> = BTreeMap::new();
    let mut routes: Vec<TopologyEdgeRoute> = Vec::with_capacity(canonical_edges.len());

    let shifted_left = |tier: TopologyTier| tier_left_x[&tier] + offset_x;
    let shifted_right = |tier: TopologyTier| tier_right_x[&tier] + offset_x;

    for (idx, edge) in canonical_edges.iter().enumerate() {
        let src = &cards[&edge.source];
        let dst = &cards[&edge.target];

        let kind = if edge.is_two_way {
            TopologyEdgeKind::TwoWay
        } else if src.group == ServiceGroup::Exception || dst.group == ServiceGroup::Exception {
            TopologyEdgeKind::Exception
        } else if src.group == ServiceGroup::Stopped
            || dst.group == ServiceGroup::Stopped
            || src.group == ServiceGroup::Other
            || dst.group == ServiceGroup::Other
            || !is_healthy_status(&src.status)
            || !is_healthy_status(&dst.status)
        {
            TopologyEdgeKind::Standby
        } else {
            TopologyEdgeKind::Active
        };

        let label = derive_edge_label(src, dst, kind, edge.is_two_way);
        let has_arrow = edge.is_two_way
            || kind == TopologyEdgeKind::Exception
            || dst.tier == TopologyTier::Dependency;

        if edge.same_column {
            let subcols = tier_subcols[&src.tier];
            if subcols <= 1 {
                let slot = same_col_slot.entry(src.tier).or_insert(0);
                let slot_idx = *slot;
                *slot += 1;

                let x1 = round1(src.x - src.width / 2.0);
                let y1 = round1(src.y + 10.0);
                let x2 = round1(dst.x - dst.width / 2.0);
                let y2 = round1(dst.y - 10.0);
                let bow = 38.0 + 16.0 * slot_idx as f64;
                let cx = round1(x1 - bow);
                let path_d = format!("M {x1},{y1} C {cx},{y1} {cx},{y2} {x2},{y2}");
                let label_x = round1(cubic_bezier_point(x1, cx, cx, x2, 0.5));
                let label_y = round1((y1 + y2) / 2.0);

                routes.push(TopologyEdgeRoute {
                    source: edge.source.clone(),
                    target: edge.target.clone(),
                    label,
                    kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    path_d,
                    label_x,
                    label_y,
                    is_two_way: edge.is_two_way,
                    has_arrow,
                    show_pill: true,
                });
            } else {
                let (sr, sc) = node_grid_pos[&edge.source];
                let (dr, dc) = node_grid_pos[&edge.target];
                if sr == dr && sc.abs_diff(dc) == 1 {
                    let forward = src.x <= dst.x;
                    let x1 = round1(if forward {
                        src.x + src.width / 2.0
                    } else {
                        src.x - src.width / 2.0
                    });
                    let x2 = round1(if forward {
                        dst.x - dst.width / 2.0
                    } else {
                        dst.x + dst.width / 2.0
                    });
                    let y1 = round1(src.y);
                    let y2 = round1(dst.y);
                    let mx = round1((x1 + x2) / 2.0);
                    let path_d = format!("M {x1},{y1} C {mx},{y1} {mx},{y2} {x2},{y2}");
                    routes.push(TopologyEdgeRoute {
                        source: edge.source.clone(),
                        target: edge.target.clone(),
                        label,
                        kind,
                        x1,
                        y1,
                        x2,
                        y2,
                        path_d,
                        label_x: mx,
                        label_y: round1(src.y - src.height / 2.0 - 14.0),
                        is_two_way: edge.is_two_way,
                        has_arrow,
                        show_pill: false,
                    });
                } else {
                    // Route through inter-row corridor so cards in between are never crossed.
                    let slot = same_col_slot.entry(src.tier).or_insert(0);
                    let slot_idx = *slot;
                    *slot += 1;
                    let lane_jitter = ((slot_idx % 3) as f64 - 1.0) * 3.0;
                    let x1 = round1(src.x);
                    let x2 = round1(dst.x);
                    let (y1, y2, bus_y) = if sr == dr {
                        let top = src.y - src.height / 2.0;
                        (round1(top), round1(top), round1(top - 14.0 + lane_jitter))
                    } else {
                        let src_bottom = src.y + src.height / 2.0;
                        let dst_top = dst.y - dst.height / 2.0;
                        (
                            round1(src_bottom),
                            round1(dst_top),
                            round1(dst_top - 14.0 + lane_jitter),
                        )
                    };
                    let waypoints = [(x1, y1), (x1, bus_y), (x2, bus_y), (x2, y2)];
                    let path_d = rounded_orthogonal_path(
                        &snap_waypoints(&waypoints, options.snap_runs),
                        BUS_CORNER_RADIUS,
                    );
                    routes.push(TopologyEdgeRoute {
                        source: edge.source.clone(),
                        target: edge.target.clone(),
                        label,
                        kind,
                        x1,
                        y1,
                        x2,
                        y2,
                        path_d,
                        label_x: round1((x1 + x2) / 2.0),
                        label_y: bus_y,
                        is_two_way: edge.is_two_way,
                        has_arrow,
                        show_pill: false,
                    });
                }
            }
        } else if !dense {
            // Classic unobstructed 3-column S-curve Bézier routing.
            let forward = src.x <= dst.x;
            let x1 = round1(if forward {
                src.x + src.width / 2.0
            } else {
                src.x - src.width / 2.0
            });
            let x2 = round1(if forward {
                dst.x - dst.width / 2.0
            } else {
                dst.x + dst.width / 2.0
            });

            let out_offset = port_offset(
                &out_ports[&edge.source],
                idx,
                if src.tier == TopologyTier::Gateway {
                    12.0
                } else {
                    6.0
                },
            );
            let in_offset = port_offset(&in_ports[&edge.target], idx, 10.0);
            let y1 = round1(src.y + out_offset);
            let y2 = round1(dst.y + in_offset);

            let dx = x2 - x1;
            let cx1 = round1(x1 + dx * 0.42);
            let cx2 = round1(x1 + dx * 0.48);
            let path_d = format!("M {x1},{y1} C {cx1},{y1} {cx2},{y2} {x2},{y2}");

            // Place pill slightly toward target card (just like T3 Code's fanned pills)
            // so multi-edge fan-outs have generous vertical separation.
            let t_label = if out_ports[&edge.source].len() > 2 {
                0.66
            } else {
                0.56
            };
            let label_x = round1(cubic_bezier_point(x1, cx1, cx2, x2, t_label));
            let label_y = round1(cubic_bezier_point(y1, y1, y2, y2, t_label));

            routes.push(TopologyEdgeRoute {
                source: edge.source.clone(),
                target: edge.target.clone(),
                label,
                kind,
                x1,
                y1,
                x2,
                y2,
                path_d,
                label_x,
                label_y,
                is_two_way: edge.is_two_way,
                has_arrow,
                show_pill: true,
            });
        } else {
            // Dense mode: route cleanly without crossing any card.
            let src_subcols = tier_subcols[&src.tier];
            let dst_subcols = tier_subcols[&dst.tier];
            let (_, sc) = node_grid_pos[&edge.source];
            let (_, dc) = node_grid_pos[&edge.target];

            let skips_middle = src.tier == TopologyTier::Gateway
                && dst.tier == TopologyTier::Dependency
                && has_service;

            let adjacent_unobstructed = !skips_middle
                && src.x < dst.x
                && sc == src_subcols - 1
                && dc == 0
                && !(src.tier == TopologyTier::Gateway && dst_subcols > 1);

            if adjacent_unobstructed {
                // Direct unobstructed gap (e.g. AetherFlow API -> AetherFlow Runner / SQLite WAL).
                let x1 = round1(src.x + src.width / 2.0);
                let x2 = round1(dst.x - dst.width / 2.0);
                let out_offset = port_offset(&out_ports[&edge.source], idx, 8.0);
                let in_offset = port_offset(&in_ports[&edge.target], idx, 10.0);
                let y1 = round1(src.y + out_offset);
                let y2 = round1(dst.y + in_offset);
                let dx = x2 - x1;
                let cx1 = round1(x1 + dx * 0.42);
                let cx2 = round1(x1 + dx * 0.48);
                let path_d = format!("M {x1},{y1} C {cx1},{y1} {cx2},{y2} {x2},{y2}");
                let (label_x, label_y) = if options.compact {
                    // Compact gutters are barely wider than a chip: end the chip a fixed gap
                    // before the target card and centre it on this edge's own curve, so it
                    // clears the source "+" and reads as belonging to its own edge after the
                    // fan-out.
                    let chip_w = compact_edge_pill_width(&label);
                    let label_x = round1(x2 - COMPACT_PILL_TARGET_GAP - chip_w / 2.0);
                    (label_x, adjacent_edge_y_at_x(x1, y1, x2, y2, label_x))
                } else {
                    let t_label = 0.54;
                    (
                        round1(cubic_bezier_point(x1, cx1, cx2, x2, t_label)),
                        round1(cubic_bezier_point(y1, y1, y2, y2, t_label)),
                    )
                };
                let show_pill = out_ports[&edge.source].len() <= 6;

                routes.push(TopologyEdgeRoute {
                    source: edge.source.clone(),
                    target: edge.target.clone(),
                    label,
                    kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    path_d,
                    label_x,
                    label_y,
                    is_two_way: edge.is_two_way,
                    has_arrow,
                    show_pill,
                });
            } else if src.tier == TopologyTier::Gateway
                && dst.tier == TopologyTier::Service
                && dst_subcols > 1
            {
                // Gateway -> multi-column Services grid:
                // Shared vertical trunk in the Gateway/Services gap + horizontal inter-row bus rail
                // dropping cleanly into the top center of each target card (zero card crossings).
                let gw_right = shifted_right(TopologyTier::Gateway);
                let svc_left = shifted_left(TopologyTier::Service);
                let gw_idx = gateway_order.get(&edge.source).copied().unwrap_or(0);
                let gw_count = gateway_order.len().max(1);
                let gw_offset = if gw_count > 1 {
                    (gw_idx as f64 - (gw_count - 1) as f64 / 2.0) * 10.0
                } else {
                    0.0
                };
                let (spine_dx, rail_dy) =
                    bus_lane_offsets(kind, options.compact || options.snap_runs);
                let spine_x =
                    round1(gw_right + (svc_left - gw_right) * 0.48 + gw_offset + spine_dx);
                let dst_top = round1(dst.y - dst.height / 2.0);
                let bus_y = round1(dst_top - 14.0 + rail_dy);
                let in_dx = port_offset(&in_ports[&edge.target], idx, 14.0);
                let entry_x = round1(dst.x + in_dx);

                let (x1, y1, waypoints): (f64, f64, Vec<(f64, f64)>) = if sc == src_subcols - 1 {
                    let sx = round1(src.x + src.width / 2.0);
                    let sy = round1(src.y);
                    (
                        sx,
                        sy,
                        vec![
                            (sx, sy),
                            (spine_x, sy),
                            (spine_x, bus_y),
                            (entry_x, bus_y),
                            (entry_x, dst_top),
                        ],
                    )
                } else {
                    let sx = round1(src.x);
                    let src_top = round1(src.y - src.height / 2.0);
                    let src_rail_y = round1(src_top - 14.0 + rail_dy);
                    (
                        sx,
                        src_top,
                        vec![
                            (sx, src_top),
                            (sx, src_rail_y),
                            (spine_x, src_rail_y),
                            (spine_x, bus_y),
                            (entry_x, bus_y),
                            (entry_x, dst_top),
                        ],
                    )
                };

                let path_d = rounded_orthogonal_path(
                    &snap_waypoints(&waypoints, options.snap_runs),
                    BUS_CORNER_RADIUS,
                );
                routes.push(TopologyEdgeRoute {
                    source: edge.source.clone(),
                    target: edge.target.clone(),
                    label,
                    kind,
                    x1,
                    y1,
                    x2: entry_x,
                    y2: dst_top,
                    path_d,
                    label_x: entry_x,
                    label_y: round1(dst_top - 14.0),
                    is_two_way: edge.is_two_way,
                    has_arrow,
                    show_pill: false,
                });
            } else {
                // Multi-column fallback (inner Service -> Dependency, Gateway -> Dependency over Services,
                // or reverse cross-tier edges): route through horizontal row corridors and tier gap spines.
                let (spine_dx, rail_dy) =
                    bus_lane_offsets(kind, options.compact || options.snap_runs);
                let dst_left = shifted_left(dst.tier);
                let src_right = shifted_right(src.tier);
                let spine_x = if src.x < dst.x {
                    round1(dst_left - spacing.service_to_dependency * 0.45 + spine_dx)
                } else {
                    round1(src_right + spacing.gateway_to_service * 0.45 + spine_dx)
                };

                let (x1, y1, start_rail_y) = if skips_middle {
                    let sx = round1(src.x + src.width / 2.0);
                    let sy = round1(src.y);
                    (sx, sy, round1(header_y + 18.0 + rail_dy))
                } else if sc == src_subcols - 1 && src.x < dst.x {
                    (
                        round1(src.x + src.width / 2.0),
                        round1(src.y),
                        round1(src.y),
                    )
                } else {
                    let sx = round1(src.x);
                    let sb = round1(src.y + src.height / 2.0);
                    (sx, sb, round1(sb + 14.0 + rail_dy))
                };

                let (x2, y2, end_waypoints): (f64, f64, Vec<(f64, f64)>) =
                    if dc == 0 && src.x < dst.x {
                        let dx = round1(dst.x - dst.width / 2.0);
                        let dy = round1(dst.y + port_offset(&in_ports[&edge.target], idx, 10.0));
                        (dx, dy, vec![(spine_x, dy), (dx, dy)])
                    } else {
                        let dx = round1(dst.x + port_offset(&in_ports[&edge.target], idx, 14.0));
                        let dt = round1(dst.y - dst.height / 2.0);
                        let dst_rail_y = round1(dt - 14.0 + rail_dy);
                        (
                            dx,
                            dt,
                            vec![(spine_x, dst_rail_y), (dx, dst_rail_y), (dx, dt)],
                        )
                    };

                let mut waypoints = Vec::with_capacity(6);
                waypoints.push((x1, y1));
                if skips_middle {
                    // v1 keeps its fixed 32px; compact gutters keep the spine clear of the bus trunk.
                    let left_spine_dx = if options.compact {
                        spacing.gateway_to_service * 0.75
                    } else {
                        32.0
                    };
                    let left_spine = round1(shifted_right(src.tier) + left_spine_dx + spine_dx);
                    waypoints.push((left_spine, y1));
                    waypoints.push((left_spine, start_rail_y));
                    waypoints.push((spine_x, start_rail_y));
                } else if (start_rail_y - y1).abs() > 0.5 {
                    waypoints.push((x1, start_rail_y));
                    waypoints.push((spine_x, start_rail_y));
                } else {
                    waypoints.push((spine_x, y1));
                }
                waypoints.extend(end_waypoints);

                let path_d = rounded_orthogonal_path(
                    &snap_waypoints(&waypoints, options.snap_runs),
                    BUS_CORNER_RADIUS,
                );
                routes.push(TopologyEdgeRoute {
                    source: edge.source.clone(),
                    target: edge.target.clone(),
                    label,
                    kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    path_d,
                    label_x: round1((spine_x + x2) / 2.0),
                    label_y: round1(y2 - 14.0),
                    is_two_way: edge.is_two_way,
                    has_arrow,
                    show_pill: false,
                });
            }
        }
    }

    // Guarantee non-overlapping visible edge pill positions even on multi-source graphs.
    if dense && options.snap_runs {
        resolve_fit_edge_pills(&mut routes, options.compact);
    } else {
        deoverlap_edge_pills(&mut routes, height);
    }

    // Paint standby/active rails first and exceptions/two-way on top so errors stay unmistakable.
    routes.sort_by_key(|route| edge_draw_priority(route.kind));

    // Emit nodes in clean column-top-to-bottom deterministic order.
    let mut ordered_nodes: Vec<TopologyCardNode> = Vec::with_capacity(cards.len());
    for (_, ids) in &active_tiers {
        for id in ids {
            if let Some(card) = cards.remove(id) {
                ordered_nodes.push(card);
            }
        }
    }

    TieredTopologyLayout {
        width: round1(width),
        height: round1(height),
        dense,
        columns,
        nodes: ordered_nodes,
        edges: routes,
    }
}

fn average_rank(neighbors: &[String], ranks: &BTreeMap<String, usize>) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for neighbor in neighbors {
        if let Some(&rank) = ranks.get(neighbor) {
            sum += rank as f64;
            count += 1;
        }
    }
    if count == 0 {
        f64::INFINITY
    } else {
        sum / count as f64
    }
}

fn port_offset(port_list: &[usize], edge_idx: usize, max_half_band: f64) -> f64 {
    let count = port_list.len();
    if count <= 1 {
        return 0.0;
    }
    let pos = port_list.iter().position(|&i| i == edge_idx).unwrap_or(0);
    let band = max_half_band.min((count - 1) as f64 * 4.5);
    let t = (pos as f64) / ((count - 1) as f64) - 0.5;
    t * 2.0 * band
}

fn resolve_fit_edge_pills(routes: &mut [TopologyEdgeRoute], compact: bool) {
    const PILL_HALF_H: f64 = 9.5;
    const CURVE_MARGIN_X: f64 = 3.0;
    const CURVE_MARGIN_Y: f64 = 3.0;

    fn bezier_intersects_box(
        edge: &TopologyEdgeRoute,
        cx: f64,
        cy: f64,
        half_w: f64,
        half_h: f64,
    ) -> bool {
        let dx = edge.x2 - edge.x1;
        let cx1 = round1(edge.x1 + dx * 0.42);
        let cx2 = round1(edge.x1 + dx * 0.48);
        for step in 0..=28 {
            let t = step as f64 / 28.0;
            let px = cubic_bezier_point(edge.x1, cx1, cx2, edge.x2, t);
            let py = cubic_bezier_point(edge.y1, edge.y1, edge.y2, edge.y2, t);
            if (px - cx).abs() <= half_w + CURVE_MARGIN_X
                && (py - cy).abs() <= half_h + CURVE_MARGIN_Y
            {
                return true;
            }
        }
        false
    }

    let mut gutters: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (idx, route) in routes.iter().enumerate() {
        if !route.path_d.contains(" L ") && route.x2 > route.x1 {
            let key = (
                (route.x1 * 10.0).round() as i64,
                (route.x2 * 10.0).round() as i64,
            );
            gutters.entry(key).or_default().push(idx);
        }
    }

    for gutter_indices in gutters.into_values() {
        let visible: Vec<usize> = gutter_indices
            .iter()
            .copied()
            .filter(|&i| routes[i].show_pill && !routes[i].label.is_empty())
            .collect();
        if visible.is_empty() {
            continue;
        }

        let mut bundles: BTreeMap<(String, String, &'static str), Vec<usize>> = BTreeMap::new();
        for &idx in &visible {
            bundles
                .entry((
                    routes[idx].target.clone(),
                    routes[idx].label.clone(),
                    routes[idx].kind.as_str(),
                ))
                .or_default()
                .push(idx);
        }

        let mut placed: Vec<(f64, f64, f64)> = Vec::new();
        let mut handled: BTreeSet<usize> = BTreeSet::new();

        for ((_target, label, _kind), mut members) in bundles {
            if members.len() < 2 {
                continue;
            }
            let half_w = compact_edge_pill_width(&label) / 2.0;
            let crosses_sibling = members.iter().any(|&i| {
                let cx = if compact {
                    routes[i].label_x
                } else {
                    let min_cx = routes[i].x1 + DENSE_CONNECTOR_CLEARANCE + half_w;
                    let max_cx = routes[i].x2 - 6.0 - half_w;
                    routes[i].label_x.clamp(min_cx, max_cx.max(min_cx))
                };
                let cy = adjacent_edge_y_at_x(
                    routes[i].x1,
                    routes[i].y1,
                    routes[i].x2,
                    routes[i].y2,
                    cx,
                );
                members.iter().any(|&j| {
                    j != i && bezier_intersects_box(&routes[j], cx, cy, half_w, PILL_HALF_H)
                })
            });
            if !crosses_sibling {
                continue;
            }

            // Collapse converging duplicate edges into one shared target-side chip so stacked
            // identical chips do not straddle both curves.
            members.sort_by(|&a, &b| {
                (routes[a].y2 - routes[a].y1)
                    .abs()
                    .total_cmp(&(routes[b].y2 - routes[b].y1).abs())
                    .then_with(|| routes[a].source.cmp(&routes[b].source))
            });
            let rep = members[0];
            let min_cx = round1(routes[rep].x1 + DENSE_CONNECTOR_CLEARANCE + half_w);
            let max_cx = round1(routes[rep].x2 - 6.0 - half_w);
            if min_cx > max_cx {
                for &idx in &members {
                    routes[idx].show_pill = false;
                    handled.insert(idx);
                }
                continue;
            }
            let cx =
                round1((routes[rep].x2 - COMPACT_PILL_TARGET_GAP - half_w).clamp(min_cx, max_cx));
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for &idx in &members {
                let ey = adjacent_edge_y_at_x(
                    routes[idx].x1,
                    routes[idx].y1,
                    routes[idx].x2,
                    routes[idx].y2,
                    cx,
                );
                min_y = min_y.min(ey);
                max_y = max_y.max(ey);
                if idx != rep {
                    routes[idx].show_pill = false;
                }
                handled.insert(idx);
            }
            let cy = round1((min_y + max_y) / 2.0);
            routes[rep].label_x = cx;
            routes[rep].label_y = cy;
            routes[rep].show_pill = true;
            placed.push((cx, cy, half_w));
        }

        for &idx in &visible {
            if handled.contains(&idx) {
                continue;
            }
            let half_w = compact_edge_pill_width(&routes[idx].label) / 2.0;
            let x1 = routes[idx].x1;
            let y1 = routes[idx].y1;
            let x2 = routes[idx].x2;
            let y2 = routes[idx].y2;
            let min_cx = round1(x1 + DENSE_CONNECTOR_CLEARANCE + half_w);
            let max_cx = round1(x2 - 6.0 - half_w);
            if min_cx > max_cx {
                routes[idx].show_pill = false;
                continue;
            }

            let mut candidates: Vec<f64> = Vec::new();
            if compact {
                let pref = round1((x2 - COMPACT_PILL_TARGET_GAP - half_w).clamp(min_cx, max_cx));
                candidates.push(pref);
                candidates.push(max_cx);
                let mut x = pref - 4.0;
                while x >= min_cx - 0.1 {
                    candidates.push(round1(x.max(min_cx)));
                    x -= 4.0;
                }
                let mut x = pref + 4.0;
                while x <= max_cx + 0.1 {
                    candidates.push(round1(x.min(max_cx)));
                    x += 4.0;
                }
            } else {
                if routes[idx].label_x >= min_cx - 0.1 && routes[idx].label_x <= max_cx + 0.1 {
                    candidates.push(round1(routes[idx].label_x.clamp(min_cx, max_cx)));
                }
                let dx = x2 - x1;
                let cx1 = round1(x1 + dx * 0.42);
                let cx2 = round1(x1 + dx * 0.48);
                for t in [
                    0.62, 0.65, 0.58, 0.68, 0.54, 0.72, 0.50, 0.75, 0.46, 0.42, 0.38,
                ] {
                    let px = round1(cubic_bezier_point(x1, cx1, cx2, x2, t).clamp(min_cx, max_cx));
                    candidates.push(px);
                }
            }

            let mut chosen: Option<(f64, f64)> = None;
            for cx in candidates {
                let cy = if !compact && (cx - routes[idx].label_x).abs() < 0.1 {
                    routes[idx].label_y
                } else {
                    adjacent_edge_y_at_x(x1, y1, x2, y2, cx)
                };
                let hits_placed = placed.iter().any(|&(px, py, phw)| {
                    (cx - px).abs() < half_w + phw + 4.0 && (cy - py).abs() < 22.0
                });
                if hits_placed {
                    continue;
                }
                let hits_other_curve = gutter_indices
                    .iter()
                    .copied()
                    .filter(|&other| other != idx)
                    .any(|other| {
                        bezier_intersects_box(&routes[other], cx, cy, half_w, PILL_HALF_H)
                    });
                if !hits_other_curve {
                    chosen = Some((cx, cy));
                    break;
                }
            }

            if let Some((cx, cy)) = chosen {
                routes[idx].label_x = cx;
                routes[idx].label_y = cy;
                placed.push((cx, cy, half_w));
            } else {
                routes[idx].show_pill = false;
            }
        }
    }
}

fn deoverlap_edge_pills(routes: &mut [TopologyEdgeRoute], canvas_height: f64) {
    let visible_indices: Vec<usize> = routes
        .iter()
        .enumerate()
        .filter_map(|(i, route)| route.show_pill.then_some(i))
        .collect();
    if visible_indices.len() < 2 {
        return;
    }
    const MIN_DY: f64 = 30.0;
    const HORIZ_MARGIN: f64 = 8.0;
    let min_y = TOP_CONTENT_Y - 12.0;
    let max_y = (canvas_height - 18.0).max(min_y + MIN_DY);

    for _ in 0..24 {
        let mut moved = false;
        for a in 0..visible_indices.len() {
            for b in (a + 1)..visible_indices.len() {
                let i = visible_indices[a];
                let j = visible_indices[b];
                let half_w = (estimate_pill_width(&routes[i].label)
                    + estimate_pill_width(&routes[j].label))
                    / 2.0
                    + HORIZ_MARGIN;
                if (routes[i].label_x - routes[j].label_x).abs() < half_w {
                    let dy = routes[j].label_y - routes[i].label_y;
                    if dy.abs() < MIN_DY {
                        let push = (MIN_DY - dy.abs()) / 2.0 + 0.5;
                        if dy >= 0.0 {
                            routes[i].label_y =
                                round1((routes[i].label_y - push).clamp(min_y, max_y));
                            routes[j].label_y =
                                round1((routes[j].label_y + push).clamp(min_y, max_y));
                        } else {
                            routes[i].label_y =
                                round1((routes[i].label_y + push).clamp(min_y, max_y));
                            routes[j].label_y =
                                round1((routes[j].label_y - push).clamp(min_y, max_y));
                        }
                        moved = true;
                    }
                }
            }
        }
        if !moved {
            break;
        }
    }
}

/// Case-insensitive multi-token search matcher across service identity, status, details, tier, and group.
pub fn matches_topology_query(node: &TopologyCardNode, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let tier_tokens = match node.tier {
        TopologyTier::Gateway => "gateway ingress proxy",
        TopologyTier::Service => "service services environment",
        TopologyTier::Dependency => "dependency dependencies linked",
    };
    let group_tokens = match node.group {
        ServiceGroup::Core => "core platform",
        ServiceGroup::Active => "active running healthy",
        ServiceGroup::Stopped => "stopped inactive offline standby",
        ServiceGroup::Exception => "exception degraded failed error unhealthy",
        ServiceGroup::Other => "other standby unknown",
    };
    let haystack = format!(
        "{} {} {} {} {} {} {} {}",
        node.id,
        node.service_id,
        node.label,
        node.subtitle,
        node.details,
        node.status,
        tier_tokens,
        group_tokens
    )
    .to_lowercase();

    trimmed
        .split_whitespace()
        .all(|term| haystack.contains(&term.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn service_groups_follow_health_and_core_contracts() {
        assert!(is_core_service(" AetherFlow_API"));
        assert_eq!(
            service_group("nginx", &json!({"status":"running"})),
            ServiceGroup::Core
        );
        assert_eq!(
            service_group("sonarr", &json!({"status":"error"})),
            ServiceGroup::Exception
        );
        assert_eq!(
            service_group("x", &json!({"status":"stopped"})),
            ServiceGroup::Stopped
        );
    }

    #[test]
    fn exception_catches_install_and_component_failures() {
        for info in [
            json!({"last_job":{"action":"install","error":"failed"}}),
            json!({"health":"unhealthy"}),
            json!({"degraded_components":["db"]}),
            json!({"job_status":"install_failed"}),
        ] {
            assert!(is_service_exception(&info));
        }
        assert!(!is_service_exception(&json!({"status":"running"})));
    }

    #[test]
    fn layout_is_deterministic_bounded_and_order_independent() {
        let mut services = vec![("b".into(), json!({})), ("a".into(), json!({}))];
        let a = compute_topology_layout(&services, 800.0, 400.0);
        services.reverse();
        assert_eq!(a, compute_topology_layout(&services, 800.0, 400.0));
        assert!(a
            .iter()
            .all(|n| n.x >= 60.0 && n.x <= 740.0 && n.y.is_finite()));
        assert!(compute_topology_layout(&[], f64::NAN, 0.0).is_empty());
    }

    #[test]
    fn names_preserve_known_brands() {
        assert_eq!(format_service_name("qbittorrent"), "qBittorrent");
        assert_eq!(format_service_name("new_service"), "New Service");
        assert_eq!(
            format_service_name("aetherflow-runner"),
            "AetherFlow Runner"
        );
        assert_eq!(format_service_name("silo"), "Silo Server");
        assert_eq!(format_service_name("af-silo"), "Silo Server");
        assert_eq!(
            classify_icon("Silo Server", "silo", TopologyTier::Service),
            TopologyIconKind::Media
        );
        assert_eq!(
            classify_icon("af-silo", "af-silo", TopologyTier::Service),
            TopologyIconKind::Media
        );
    }

    #[test]
    fn tiered_layout_places_seven_node_production_topology_cleanly() {
        let mut services = vec![
            (
                "Apache2 Web Server".into(),
                json!({"service_id":"apache2","group":3,"status":"running","details":"Port 443"}),
            ),
            (
                "AetherFlow API".into(),
                json!({"service_id":"aetherflow-api","group":1,"status":"running","details":"Port 8080"}),
            ),
            (
                "Jellyfin".into(),
                json!({"service_id":"jellyfin","group":4,"status":"running","details":"Port 8096 | media.example.com"}),
            ),
            (
                "LibreSpeed".into(),
                json!({"service_id":"librespeed","group":4,"status":"running","details":"Port 8081"}),
            ),
            (
                "Nextcloud".into(),
                json!({"service_id":"nextcloud","group":4,"status":"degraded","details":"Port 8443"}),
            ),
            (
                "AetherFlow Runner".into(),
                json!({"service_id":"aetherflow-runner","group":1,"status":"running","details":"Privileged runner socket"}),
            ),
            (
                "SQLite WAL".into(),
                json!({"group":2,"status":"running","details":"SQLite (WAL mode)"}),
            ),
        ];
        let mut links = vec![
            ("Apache2 Web Server".into(), "AetherFlow API".into()),
            ("Apache2 Web Server".into(), "Jellyfin".into()),
            ("Apache2 Web Server".into(), "LibreSpeed".into()),
            ("Apache2 Web Server".into(), "Nextcloud".into()),
            ("AetherFlow API".into(), "AetherFlow Runner".into()),
            ("AetherFlow API".into(), "SQLite WAL".into()),
        ];

        let layout = compute_tiered_topology_layout(&services, &links);
        assert_eq!(layout.columns.len(), 3);
        assert_eq!(layout.columns[0].tier, TopologyTier::Gateway);
        assert_eq!(layout.columns[1].tier, TopologyTier::Service);
        assert_eq!(layout.columns[2].tier, TopologyTier::Dependency);
        assert_eq!(layout.nodes.len(), 7);
        assert_eq!(layout.edges.len(), 6);

        let node = |id: &str| layout.nodes.iter().find(|n| n.id == id).unwrap();
        assert_eq!(node("Apache2 Web Server").tier, TopologyTier::Gateway);
        assert_eq!(node("Apache2 Web Server").icon, TopologyIconKind::Gateway);
        assert_eq!(node("Apache2 Web Server").outgoing_count, 4);

        assert_eq!(node("AetherFlow API").tier, TopologyTier::Service);
        assert_eq!(node("AetherFlow API").icon, TopologyIconKind::Api);
        assert_eq!(node("AetherFlow API").outgoing_count, 2);
        assert_eq!(node("Jellyfin").icon, TopologyIconKind::Media);
        assert_eq!(node("LibreSpeed").icon, TopologyIconKind::Network);
        assert_eq!(node("Nextcloud").icon, TopologyIconKind::Cloud);
        assert_eq!(node("Nextcloud").group, ServiceGroup::Exception);
        assert_eq!(node("Nextcloud").signal_bars, 2);

        assert_eq!(node("AetherFlow Runner").tier, TopologyTier::Dependency);
        assert_eq!(node("AetherFlow Runner").icon, TopologyIconKind::Runner);
        assert!(!node("AetherFlow Runner").dashed_border);
        assert_eq!(node("SQLite WAL").tier, TopologyTier::Dependency);
        assert_eq!(node("SQLite WAL").icon, TopologyIconKind::Database);
        assert_eq!(node("SQLite WAL").signal_bars, 4);

        // Columns must flow strictly left-to-right.
        assert!(node("Apache2 Web Server").x < node("AetherFlow API").x);
        assert!(node("AetherFlow API").x < node("SQLite WAL").x);

        // Edge kinds and labels.
        let edge = |s: &str, t: &str| {
            layout
                .edges
                .iter()
                .find(|e| e.source == s && e.target == t)
                .unwrap()
        };
        assert_eq!(edge("Apache2 Web Server", "AetherFlow API").label, "Core");
        assert_eq!(edge("Apache2 Web Server", "Jellyfin").label, "HTTPS");
        assert_eq!(edge("Apache2 Web Server", "LibreSpeed").label, "Port 8081");
        assert_eq!(
            edge("Apache2 Web Server", "Nextcloud").kind,
            TopologyEdgeKind::Exception
        );
        assert!(edge("Apache2 Web Server", "Nextcloud").has_arrow);
        assert_eq!(edge("AetherFlow API", "AetherFlow Runner").label, "Socket");
        assert!(edge("AetherFlow API", "AetherFlow Runner").has_arrow);
        assert_eq!(edge("AetherFlow API", "SQLite WAL").label, "SQLite");
        assert!(edge("AetherFlow API", "SQLite WAL")
            .path_d
            .starts_with("M "));

        // Exact order independence.
        services.reverse();
        links.reverse();
        assert_eq!(layout, compute_tiered_topology_layout(&services, &links));
    }

    #[test]
    fn tiered_layout_handles_gateway_chain_and_isolated_service() {
        let services = vec![
            ("Gateway".into(), json!({"status":"running"})),
            ("Service A".into(), json!({"status":"running"})),
            ("Service B".into(), json!({"status":"stopped"})),
            ("Isolated".into(), json!({"status":"running"})),
        ];
        let links = vec![
            ("Gateway".into(), "Service A".into()),
            ("Service A".into(), "Service B".into()),
        ];

        let layout = compute_tiered_topology_layout(&services, &links);
        assert_eq!(layout.columns.len(), 3);
        assert_eq!(layout.nodes.len(), 4);
        assert_eq!(layout.edges.len(), 2);

        let node = |id: &str| layout.nodes.iter().find(|n| n.id == id).unwrap();
        assert_eq!(node("Gateway").tier, TopologyTier::Gateway);
        assert_eq!(node("Service A").tier, TopologyTier::Service);
        assert_eq!(node("Isolated").tier, TopologyTier::Service);
        assert_eq!(node("Service B").tier, TopologyTier::Dependency);
        assert!(node("Service B").dashed_border);
        assert_eq!(node("Service B").signal_bars, 0);

        let dep_edge = layout
            .edges
            .iter()
            .find(|e| e.source == "Service A" && e.target == "Service B")
            .unwrap();
        assert_eq!(dep_edge.kind, TopologyEdgeKind::Standby);
        assert_eq!(dep_edge.label, "Stopped");
        assert!(dep_edge.has_arrow);
    }

    #[test]
    fn tiered_layout_collapses_empty_columns_for_unlinked_and_empty_inputs() {
        let empty = compute_tiered_topology_layout(&[], &[]);
        assert!(empty.nodes.is_empty());
        assert!(empty.edges.is_empty());
        assert!(empty.columns.is_empty());
        assert!(empty.width >= MIN_CANVAS_WIDTH);
        assert!(empty.height >= MIN_CANVAS_HEIGHT);

        let services = vec![
            ("Alpha".into(), json!({"status":"running"})),
            ("Beta".into(), json!({"status":"running"})),
        ];
        let unlinked = compute_tiered_topology_layout(&services, &[]);
        assert_eq!(unlinked.columns.len(), 1);
        assert_eq!(unlinked.columns[0].tier, TopologyTier::Service);
        assert_eq!(unlinked.nodes.len(), 2);
        assert!(unlinked.edges.is_empty());
        // Centered horizontally inside the canvas.
        assert!((unlinked.nodes[0].x - unlinked.width / 2.0).abs() < 1.0);
    }

    #[test]
    fn tiered_layout_routes_bidirectional_and_same_column_links_as_two_way() {
        let services = vec![
            ("Gateway".into(), json!({"status":"running"})),
            ("Node Alpha".into(), json!({"status":"running"})),
            ("Node Beta".into(), json!({"status":"running"})),
        ];
        let links = vec![
            ("Gateway".into(), "Node Alpha".into()),
            ("Gateway".into(), "Node Beta".into()),
            ("Node Alpha".into(), "Node Beta".into()),
            ("Node Beta".into(), "Node Alpha".into()),
        ];

        let layout = compute_tiered_topology_layout(&services, &links);
        assert_eq!(layout.edges.len(), 3);
        let peer_edge = layout
            .edges
            .iter()
            .find(|e| e.is_two_way)
            .expect("expected collapsed two-way edge");
        assert_eq!(peer_edge.kind, TopologyEdgeKind::TwoWay);
        assert!(peer_edge.has_arrow);
        assert_eq!(peer_edge.label, "Two-way");
        // Left-bowing U-curve stays to the left of the column cards.
        let alpha = layout.nodes.iter().find(|n| n.id == "Node Alpha").unwrap();
        assert!(peer_edge.label_x < alpha.x - alpha.width / 2.0);
    }

    #[test]
    fn edge_pills_never_overlap_on_fanned_topology() {
        let services = vec![
            ("Apache2 Web Server".into(), json!({"status":"running"})),
            ("Svc 1".into(), json!({"status":"running"})),
            ("Svc 2".into(), json!({"status":"running"})),
            ("Svc 3".into(), json!({"status":"running"})),
            ("Svc 4".into(), json!({"status":"running"})),
            ("Svc 5".into(), json!({"status":"failed"})),
        ];
        let links = vec![
            ("Apache2 Web Server".into(), "Svc 1".into()),
            ("Apache2 Web Server".into(), "Svc 2".into()),
            ("Apache2 Web Server".into(), "Svc 3".into()),
            ("Apache2 Web Server".into(), "Svc 4".into()),
            ("Apache2 Web Server".into(), "Svc 5".into()),
        ];

        let layout = compute_tiered_topology_layout(&services, &links);
        assert_eq!(layout.edges.len(), 5);
        for i in 0..layout.edges.len() {
            for j in (i + 1)..layout.edges.len() {
                let a = &layout.edges[i];
                let b = &layout.edges[j];
                let half_w = (estimate_pill_width(&a.label) + estimate_pill_width(&b.label)) / 2.0;
                let overlaps_x = (a.label_x - b.label_x).abs() < half_w;
                let overlaps_y = (a.label_y - b.label_y).abs() < 26.0;
                assert!(
                    !(overlaps_x && overlaps_y),
                    "pills overlapped: {:?} vs {:?}",
                    (a.label.as_str(), a.label_x, a.label_y),
                    (b.label.as_str(), b.label_x, b.label_y)
                );
            }
        }
    }

    #[test]
    fn topology_query_matches_id_label_details_status_tier_and_group() {
        let services = vec![
            (
                "Jellyfin".into(),
                json!({"service_id":"jellyfin","status":"running","details":"Port 8096 | media.local"}),
            ),
            (
                "Nextcloud".into(),
                json!({"service_id":"nextcloud","status":"failed","details":"Port 8443"}),
            ),
        ];
        let layout = compute_tiered_topology_layout(&services, &[]);
        let jellyfin = layout.nodes.iter().find(|n| n.id == "Jellyfin").unwrap();
        let nextcloud = layout.nodes.iter().find(|n| n.id == "Nextcloud").unwrap();

        assert!(matches_topology_query(jellyfin, ""));
        assert!(matches_topology_query(jellyfin, "  "));
        assert!(matches_topology_query(jellyfin, "jelly"));
        assert!(matches_topology_query(jellyfin, "8096 running"));
        assert!(matches_topology_query(jellyfin, "media.local"));
        assert!(!matches_topology_query(jellyfin, "nextcloud"));
        assert!(matches_topology_query(nextcloud, "exception"));
        assert!(matches_topology_query(nextcloud, "failed 8443"));
        assert!(!matches_topology_query(nextcloud, "8096"));
    }

    #[test]
    fn dense_forty_service_topology_wraps_into_balanced_landscape_grid_with_no_overlaps() {
        let mut services = vec![
            (
                "Apache2 Web Server".into(),
                json!({"service_id":"apache2","group":3,"status":"running","details":"Port 443"}),
            ),
            (
                "AetherFlow API".into(),
                json!({"service_id":"aetherflow-api","group":1,"status":"running","details":"Port 8080"}),
            ),
            (
                "AetherFlow Runner".into(),
                json!({"service_id":"aetherflow-runner","group":1,"status":"running","details":"Privileged runner socket"}),
            ),
            (
                "SQLite WAL".into(),
                json!({"group":2,"status":"running","details":"SQLite (WAL mode)"}),
            ),
        ];
        let mut links = vec![
            ("Apache2 Web Server".into(), "AetherFlow API".into()),
            ("AetherFlow API".into(), "AetherFlow Runner".into()),
            ("AetherFlow API".into(), "SQLite WAL".into()),
        ];

        // 26 Gateway-routed services (including 4 exceptions and 2 stopped) + 10 standalone services = 40 total, 29 links.
        for i in 1..=26 {
            let id = format!("App {i:02}");
            let status = if i <= 4 {
                "failed"
            } else if i <= 6 {
                "stopped"
            } else {
                "running"
            };
            services.push((
                id.clone(),
                json!({"service_id": format!("app-{i:02}"), "group": 4, "status": status, "details": format!("Port {}", 8100 + i)}),
            ));
            links.push(("Apache2 Web Server".into(), id));
        }
        for i in 1..=10 {
            let id = format!("Worker {i:02}");
            let status = if i <= 2 { "stopped" } else { "running" };
            services.push((
                id,
                json!({"service_id": format!("worker-{i:02}"), "group": 4, "status": status, "details": format!("Port {}", 9100 + i)}),
            ));
        }

        let layout = compute_tiered_topology_layout(&services, &links);
        assert!(layout.dense);
        assert_eq!(layout.nodes.len(), 40);
        assert_eq!(layout.edges.len(), 29);
        assert_eq!(layout.columns.len(), 3);
        assert_eq!(layout.columns[0].count, 1);
        assert_eq!(layout.columns[1].count, 37);
        assert_eq!(layout.columns[2].count, 2);

        // Aspect ratio must be comfortably landscape (never a tall thin vertical sliver).
        let aspect = layout.width / layout.height;
        assert!(
            (1.8..=3.1).contains(&aspect),
            "expected balanced landscape aspect ratio, got {aspect:.2} ({}x{})",
            layout.width,
            layout.height
        );

        // Strictly left-to-right tiers.
        let gw = layout
            .nodes
            .iter()
            .find(|n| n.id == "Apache2 Web Server")
            .unwrap();
        let api = layout
            .nodes
            .iter()
            .find(|n| n.id == "AetherFlow API")
            .unwrap();
        let runner = layout
            .nodes
            .iter()
            .find(|n| n.id == "AetherFlow Runner")
            .unwrap();
        let sqlite = layout.nodes.iter().find(|n| n.id == "SQLite WAL").unwrap();
        let max_service_x = layout
            .nodes
            .iter()
            .filter(|n| n.tier == TopologyTier::Service)
            .map(|n| n.x)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_service_x = layout
            .nodes
            .iter()
            .filter(|n| n.tier == TopologyTier::Service)
            .map(|n| n.x)
            .fold(f64::INFINITY, f64::min);

        assert!(gw.x + gw.width / 2.0 < min_service_x - api.width / 2.0);
        assert!(max_service_x + api.width / 2.0 < runner.x - runner.width / 2.0);
        assert!(max_service_x + api.width / 2.0 < sqlite.x - sqlite.width / 2.0);
        // AetherFlow API (feeds Dependencies) sits in the rightmost Service sub-column.
        assert!(
            (api.x - max_service_x).abs() < 0.5,
            "expected API in rightmost service sub-column: api.x={}, max={}",
            api.x,
            max_service_x
        );

        // Zero overlapping cards across all 40 nodes with generous visual clearance.
        for i in 0..layout.nodes.len() {
            for j in (i + 1)..layout.nodes.len() {
                let a = &layout.nodes[i];
                let b = &layout.nodes[j];
                let dx = (a.x - b.x).abs();
                let dy = (a.y - b.y).abs();
                let min_dx = (a.width + b.width) / 2.0 + 14.0;
                let min_dy = (a.height + b.height) / 2.0 + 18.0;
                assert!(
                    dx >= min_dx || dy >= min_dy,
                    "cards overlapped or lacked clearance: {} ({},{}) vs {} ({},{})",
                    a.id,
                    a.x,
                    a.y,
                    b.id,
                    b.x,
                    b.y
                );
            }
        }

        // Direct API -> Dependency links keep visible pills; bulk Gateway bus links hide pills until hover.
        for edge in &layout.edges {
            assert!(
                edge.path_d.starts_with("M ") && edge.path_d.contains(" C "),
                "edge {}->{} must use cubic Bézier path: {}",
                edge.source,
                edge.target,
                edge.path_d
            );
            if edge.source == "AetherFlow API" {
                assert!(
                    edge.show_pill,
                    "API -> {} should keep static pill",
                    edge.target
                );
            } else if edge.source == "Apache2 Web Server" {
                assert!(
                    !edge.show_pill,
                    "bulk Gateway -> {} bus edge should defer pill to hover",
                    edge.target
                );
            }
        }

        // Exact order independence.
        services.reverse();
        links.reverse();
        assert_eq!(layout, compute_tiered_topology_layout(&services, &links));
    }

    #[test]
    fn dense_unlinked_thirty_service_topology_uses_multi_column_grid() {
        let services: Vec<(String, Value)> = (1..=30)
            .map(|i| (format!("Service {i:02}"), json!({"status": "running"})))
            .collect();
        let layout = compute_tiered_topology_layout(&services, &[]);
        assert!(layout.dense);
        assert_eq!(layout.columns.len(), 1);
        assert_eq!(layout.columns[0].count, 30);
        assert!(layout.columns[0].span_width > DENSE_SERVICE_WIDTH * 3.0);
        let aspect = layout.width / layout.height;
        assert!(
            (1.5..=3.2).contains(&aspect),
            "expected balanced landscape grid for unlinked services, got {aspect:.2}"
        );
    }

    #[test]
    fn six_service_boundary_stays_single_column() {
        let mut services = vec![("Apache2 Web Server".into(), json!({"status":"running"}))];
        let mut links = Vec::new();
        for i in 1..=6 {
            let id = format!("Svc {i}");
            services.push((id.clone(), json!({"status":"running"})));
            links.push(("Apache2 Web Server".into(), id));
        }
        let layout = compute_tiered_topology_layout(&services, &links);
        assert!(!layout.dense);
        assert!(layout.edges.iter().all(|e| e.show_pill));
    }

    type Fixture = (Vec<(String, Value)>, Vec<(String, String)>);

    fn dashboard_fixture() -> Fixture {
        let nodes: [(&str, &str, &str); 16] = [
            ("aetherflow-api", "running", "Rust control plane · v4.0.1"),
            ("aetherflow-runner", "running", "Privileged socket daemon"),
            (
                "af-transcode-worker",
                "running",
                "Distributed FFmpeg dispatcher",
            ),
            ("jellyfin", "running", "12.4.0 · 2 active streams"),
            ("plex", "running", "1.41.5 · 1 active stream"),
            ("sonarr", "running", "4.0.12 · TV automation"),
            ("radarr", "running", "5.19.3 · Movie automation"),
            ("prowlarr", "running", "1.31.2 · Indexer proxy"),
            ("qbittorrent", "running", "5.0.4 · WireGuard routed"),
            ("grafana", "running", "11.5.1 · Dashboards"),
            ("prometheus", "running", "3.2.1 · Metrics store"),
            ("bazarr", "running", "Port 6767"),
            ("lidarr", "running", "Port 8686"),
            ("overseerr", "running", "Port 5055"),
            ("tautulli", "running", "Port 8181"),
            ("nextcloud", "running", "Port 8443"),
        ];
        let services = nodes
            .iter()
            .map(|(id, status, details)| {
                (
                    (*id).to_string(),
                    json!({"status": status, "details": details}),
                )
            })
            .collect();
        let links = [
            ("aetherflow-api", "aetherflow-runner"),
            ("aetherflow-api", "af-transcode-worker"),
            ("aetherflow-api", "jellyfin"),
            ("aetherflow-api", "plex"),
            ("jellyfin", "af-transcode-worker"),
            ("sonarr", "prowlarr"),
            ("radarr", "prowlarr"),
            ("sonarr", "qbittorrent"),
            ("radarr", "qbittorrent"),
            ("grafana", "prometheus"),
            ("prometheus", "aetherflow-api"),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect();
        (services, links)
    }

    fn dense_forty_fixture() -> Fixture {
        let mut services: Vec<(String, Value)> = vec![
            (
                "Apache2 Web Server".into(),
                json!({"service_id":"apache2","status":"running","details":"Port 443"}),
            ),
            (
                "AetherFlow API".into(),
                json!({"service_id":"aetherflow-api","status":"running","details":"Port 8080"}),
            ),
            (
                "AetherFlow Runner".into(),
                json!({"service_id":"aetherflow-runner","status":"running","details":"Privileged runner socket"}),
            ),
            (
                "SQLite WAL".into(),
                json!({"status":"running","details":"SQLite (WAL mode)"}),
            ),
        ];
        let mut links: Vec<(String, String)> = vec![
            ("Apache2 Web Server".into(), "AetherFlow API".into()),
            ("AetherFlow API".into(), "AetherFlow Runner".into()),
            ("AetherFlow API".into(), "SQLite WAL".into()),
        ];
        for i in 1..=26 {
            let id = format!("App {i:02}");
            let status = match i {
                1..=4 => "failed",
                5 | 6 => "stopped",
                _ => "running",
            };
            services.push((
                id.clone(),
                json!({"status": status, "details": format!("Port {}", 8100 + i)}),
            ));
            links.push(("Apache2 Web Server".into(), id));
        }
        for i in 1..=10 {
            services.push((
                format!("Solo {i:02}"),
                json!({"status":"running","details":"Port 9100"}),
            ));
        }
        (services, links)
    }

    fn seven_node_fixture() -> Fixture {
        let services = vec![
            (
                "Apache2 Web Server".into(),
                json!({"service_id":"apache2","status":"running","details":"Port 443"}),
            ),
            (
                "AetherFlow API".into(),
                json!({"service_id":"aetherflow-api","status":"running","details":"Port 8080"}),
            ),
            (
                "Jellyfin".into(),
                json!({"status":"running","details":"Port 8096 | media.example.com"}),
            ),
            (
                "LibreSpeed".into(),
                json!({"status":"running","details":"Port 8081"}),
            ),
            (
                "Nextcloud".into(),
                json!({"status":"degraded","details":"Port 8443"}),
            ),
            (
                "AetherFlow Runner".into(),
                json!({"service_id":"aetherflow-runner","status":"running","details":"Privileged runner socket"}),
            ),
            (
                "SQLite WAL".into(),
                json!({"status":"running","details":"SQLite (WAL mode)"}),
            ),
        ];
        let links = vec![
            ("Apache2 Web Server".into(), "AetherFlow API".into()),
            ("Apache2 Web Server".into(), "Jellyfin".into()),
            ("Apache2 Web Server".into(), "LibreSpeed".into()),
            ("Apache2 Web Server".into(), "Nextcloud".into()),
            ("AetherFlow API".into(), "AetherFlow Runner".into()),
            ("AetherFlow API".into(), "SQLite WAL".into()),
        ];
        (services, links)
    }

    /// FNV-1a (64-bit) over every node position and every edge route of a layout, so any
    /// change to v1 geometry (spacing, routing, lanes, label placement) changes the hash.
    fn layout_fingerprint(layout: &TieredTopologyLayout) -> u64 {
        let mut text = format!(
            "{}x{} dense={}\n",
            layout.width, layout.height, layout.dense
        );
        for column in &layout.columns {
            text.push_str(&format!(
                "col {:?} {} {} {} {}\n",
                column.tier, column.x, column.y, column.count, column.span_width
            ));
        }
        for node in &layout.nodes {
            text.push_str(&format!(
                "node {} {:?} {} {} {} {}\n",
                node.id, node.tier, node.x, node.y, node.width, node.height
            ));
        }
        for edge in &layout.edges {
            text.push_str(&format!(
                "edge {}>{} {:?} {} {} {} {} {} {} {} {} {} {} {}\n",
                edge.source,
                edge.target,
                edge.kind,
                edge.label,
                edge.x1,
                edge.y1,
                edge.x2,
                edge.y2,
                edge.path_d,
                edge.label_x,
                edge.label_y,
                edge.show_pill,
                edge.has_arrow,
                edge.is_two_way
            ));
        }
        text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    #[test]
    fn default_layout_options_keep_v1_geometry_byte_identical() {
        assert_eq!(
            TopologyLayoutOptions::default(),
            TopologyLayoutOptions {
                compact: false,
                snap_runs: false
            }
        );
        // v1 golden: every node position, edge route (`path_d`), lane and label position of the
        // three fixtures, pinned from the r4 (pre-r5) build. Any change to the v1 constants,
        // `TierSpacing::for_layout`'s v1 arms, lanes or routing changes these hashes.
        for ((services, links), golden) in [
            (seven_node_fixture(), 0x6e18_d384_3427_d0b3_u64),
            (dashboard_fixture(), 0xfd11_361a_29ca_e2ae_u64),
            (dense_forty_fixture(), 0x4791_e6a6_99ac_368d_u64),
        ] {
            let v1 = compute_tiered_topology_layout(&services, &links);
            assert_eq!(
                layout_fingerprint(&v1),
                golden,
                "v1 geometry changed ({} nodes)",
                v1.nodes.len()
            );
        }
        // Pin the v1 natural widths so a constant change cannot slip through unnoticed.
        let (services, links) = seven_node_fixture();
        let v1 = compute_tiered_topology_layout(&services, &links);
        assert!(!v1.dense);
        assert_eq!(
            v1.width,
            PAD_X * 2.0
                + GATEWAY_WIDTH
                + GAP_GATEWAY_TO_SERVICE
                + SERVICE_WIDTH
                + GAP_SERVICE_TO_DEPENDENCY
                + DEPENDENCY_WIDTH
        );
        assert_eq!(v1.width, 1100.0);
        let (services, links) = dashboard_fixture();
        let v1 = compute_tiered_topology_layout(&services, &links);
        assert!(v1.dense);
        assert_eq!(v1.width, 1172.0);
    }

    #[test]
    fn compact_layout_only_tightens_horizontal_gutters_and_keeps_pills_clear_of_cards() {
        for (services, links) in [
            seven_node_fixture(),
            dashboard_fixture(),
            dense_forty_fixture(),
        ] {
            let v1 = compute_tiered_topology_layout(&services, &links);
            let compact = compute_tiered_topology_layout_with(
                &services,
                &links,
                TopologyLayoutOptions {
                    compact: true,
                    snap_runs: true,
                },
            );
            assert_eq!(compact.dense, v1.dense);
            assert_eq!(compact.height, v1.height);
            assert_eq!(compact.nodes.len(), v1.nodes.len());
            assert_eq!(compact.edges.len(), v1.edges.len());
            let v1_spacing = TierSpacing::for_layout(v1.dense, false);
            let spacing = TierSpacing::for_layout(v1.dense, true);
            let tiers: Vec<TopologyTier> = v1.columns.iter().map(|c| c.tier).collect();
            let mut saved = 2.0 * (v1_spacing.pad_x - spacing.pad_x);
            for pair in tiers.windows(2) {
                saved += v1_spacing.gap(pair[0], pair[1]) - spacing.gap(pair[0], pair[1]);
            }
            if v1.dense && tiers.contains(&TopologyTier::Gateway) {
                saved += GATEWAY_WIDTH - COMPACT_DENSE_GATEWAY_WIDTH;
            }
            if v1.width > MIN_CANVAS_WIDTH {
                assert!(
                    (v1.width - compact.width - saved).abs() < 0.11,
                    "saved {saved}"
                );
            }
            // Same nodes, same tiers, same rows; only x shifts (and dense compact Gateway slims to 180px).
            for (a, b) in v1.nodes.iter().zip(&compact.nodes) {
                assert_eq!(a.id, b.id);
                assert_eq!(a.tier, b.tier);
                assert_eq!(a.y, b.y);
                let expected_w = if v1.dense && a.tier == TopologyTier::Gateway {
                    COMPACT_DENSE_GATEWAY_WIDTH
                } else {
                    a.width
                };
                assert_eq!((expected_w, a.height), (b.width, b.height));
            }
            // No two cards overlap, and every card stays inside the canvas.
            for (i, a) in compact.nodes.iter().enumerate() {
                assert!(a.x - a.width / 2.0 >= 0.0 && a.x + a.width / 2.0 <= compact.width);
                for b in compact.nodes.iter().skip(i + 1) {
                    let overlap_x = (a.x - b.x).abs() < (a.width + b.width) / 2.0;
                    let overlap_y = (a.y - b.y).abs() < (a.height + b.height) / 2.0;
                    assert!(!(overlap_x && overlap_y), "{} overlaps {}", a.id, b.id);
                }
            }
            // Pills shown at rest never sit on a card.
            for edge in compact.edges.iter().filter(|e| e.show_pill) {
                let half_w = estimate_pill_width(&edge.label) / 2.0 - 4.0;
                for card in &compact.nodes {
                    let overlap_x = (edge.label_x - card.x).abs() < half_w + card.width / 2.0;
                    let overlap_y = (edge.label_y - card.y).abs() < 9.5 + card.height / 2.0;
                    assert!(
                        !(overlap_x && overlap_y),
                        "pill {} ({}→{}) overlaps {}",
                        edge.label,
                        edge.source,
                        edge.target,
                        card.id
                    );
                }
            }
        }
        // The dashboard map fits a 941.9px canvas (1280px window with a classic 10px page
        // scrollbar) at the 12px title floor; its floor is 1010 x 0.924 = 933.3px.
        let (services, links) = dashboard_fixture();
        let compact = compute_tiered_topology_layout_with(
            &services,
            &links,
            TopologyLayoutOptions {
                compact: true,
                snap_runs: true,
            },
        );
        assert_eq!(compact.width, 1010.0);
        assert!(compact.width * (12.0 / 13.0) <= 941.9 - 8.0);
    }

    /// The "+" connector on a dense service card: radius 9.5 plus half its 1.5px ring.
    const DENSE_PLUS_EXTENT: f64 = 9.5 + 0.75;

    #[test]
    fn compact_chips_clear_the_connector_and_target_and_sit_on_their_own_edge() {
        for compact in [true, false] {
            for (services, links) in [dashboard_fixture(), dense_forty_fixture()] {
                let layout = compute_tiered_topology_layout_with(
                    &services,
                    &links,
                    TopologyLayoutOptions {
                        compact,
                        snap_runs: true,
                    },
                );
                assert!(layout.dense);
                let pills: Vec<&TopologyEdgeRoute> =
                    layout.edges.iter().filter(|e| e.show_pill).collect();
                for edge in &pills {
                    let half = compact_edge_pill_width(&edge.label) / 2.0;
                    let left = edge.label_x - half;
                    let right = edge.label_x + half;
                    assert!(
                        left >= edge.x1 + DENSE_PLUS_EXTENT + 6.0,
                        "compact={compact} {}→{} chip starts {:.1}px after the connector",
                        edge.source,
                        edge.target,
                        left - edge.x1 - DENSE_PLUS_EXTENT
                    );
                    assert!(
                        right <= edge.x2 - 6.0,
                        "compact={compact} {}→{} chip ends {:.1}px before the target",
                        edge.source,
                        edge.target,
                        edge.x2 - right
                    );
                    let bundle_members: Vec<&TopologyEdgeRoute> = layout
                        .edges
                        .iter()
                        .filter(|other| {
                            !other.path_d.contains(" L ")
                                && other.target == edge.target
                                && other.label == edge.label
                                && other.kind == edge.kind
                        })
                        .collect();
                    let ys: Vec<f64> = bundle_members
                        .iter()
                        .map(|m| adjacent_edge_y_at_x(m.x1, m.y1, m.x2, m.y2, edge.label_x))
                        .collect();
                    let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
                    let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    assert!(
                        edge.label_y >= min_y - 4.0 && edge.label_y <= max_y + 4.0,
                        "compact={compact} {}→{} chip y={} outside bundle [{min_y}, {max_y}]",
                        edge.source,
                        edge.target,
                        edge.label_y
                    );
                    // No visible chip crosses any unrelated edge's curve in the same gutter.
                    for other in layout.edges.iter().filter(|o| {
                        !o.path_d.contains(" L ")
                            && (o.x1 - edge.x1).abs() < 0.5
                            && (o.x2 - edge.x2).abs() < 0.5
                            && !(o.target == edge.target
                                && o.label == edge.label
                                && o.kind == edge.kind)
                    }) {
                        let dx = other.x2 - other.x1;
                        let cx1 = round1(other.x1 + dx * 0.42);
                        let cx2 = round1(other.x1 + dx * 0.48);
                        for step in 0..=28 {
                            let t = step as f64 / 28.0;
                            let px = cubic_bezier_point(other.x1, cx1, cx2, other.x2, t);
                            let py = cubic_bezier_point(other.y1, other.y1, other.y2, other.y2, t);
                            let hit_x = (px - edge.label_x).abs() <= half + 2.0;
                            let hit_y = (py - edge.label_y).abs() <= 9.5 + 2.0;
                            assert!(
                                !(hit_x && hit_y),
                                "compact={compact} chip {}→{} crosses unrelated {}→{} at ({px:.1},{py:.1})",
                                edge.source,
                                edge.target,
                                other.source,
                                other.target
                            );
                        }
                    }
                }
                // Two chips never overlap.
                for (i, a) in pills.iter().enumerate() {
                    for b in pills.iter().skip(i + 1) {
                        let overlap_x = (a.label_x - b.label_x).abs()
                            < (compact_edge_pill_width(&a.label)
                                + compact_edge_pill_width(&b.label))
                                / 2.0;
                        let overlap_y = (a.label_y - b.label_y).abs() < 22.0;
                        assert!(
                            !(overlap_x && overlap_y),
                            "compact={compact} {} and {} chips overlap",
                            a.target,
                            b.target
                        );
                    }
                }
            }
        }
        let (services, links) = dashboard_fixture();
        for compact in [true, false] {
            let layout = compute_tiered_topology_layout_with(
                &services,
                &links,
                TopologyLayoutOptions {
                    compact,
                    snap_runs: true,
                },
            );
            // Converging duplicate Socket edges into af-transcode-worker share one chip:
            // 3 clean static chips (Socket -> runner, Link -> plex, Socket -> transcode).
            assert_eq!(layout.edges.iter().filter(|e| e.show_pill).count(), 3);
        }
    }

    #[test]
    fn fit_layouts_snap_bus_runs_and_widen_lanes_only_when_opted_in() {
        let (services, links) = dense_forty_fixture();
        let v1 = compute_tiered_topology_layout(&services, &links);
        let roomy = compute_tiered_topology_layout_with(
            &services,
            &links,
            TopologyLayoutOptions {
                compact: false,
                snap_runs: true,
            },
        );
        // Roomy fit layouts keep the v1 spacing: same size, same cards, same labels.
        assert_eq!((roomy.width, roomy.height), (v1.width, v1.height));
        assert_eq!(roomy.nodes, v1.nodes);
        for (a, b) in roomy.edges.iter().zip(&v1.edges) {
            assert_eq!((&a.source, &a.target), (&b.source, &b.target));
            assert_eq!((a.label_x, a.label_y), (b.label_x, b.label_y));
        }
        // Every straight run of a snapped bus route sits on whole units.
        for layout in [
            &roomy,
            &compute_tiered_topology_layout_with(
                &services,
                &links,
                TopologyLayoutOptions {
                    compact: true,
                    snap_runs: true,
                },
            ),
        ] {
            for edge in layout.edges.iter().filter(|e| e.path_d.contains(" L ")) {
                // Walk the commands; each `L` run keeps its constant coordinate whole.
                let mut last = (f64::NAN, f64::NAN);
                let mut command = "";
                for token in edge.path_d.split(' ') {
                    if matches!(token, "M" | "L" | "C") {
                        command = token;
                        continue;
                    }
                    let (x, y) = token.split_once(',').unwrap();
                    let point: (f64, f64) = (x.parse().unwrap(), y.parse().unwrap());
                    if command == "L" {
                        if (point.1 - last.1).abs() < 1e-9 {
                            assert_eq!(point.1.fract(), 0.0, "{}", edge.path_d);
                        } else if (point.0 - last.0).abs() < 1e-9 {
                            assert_eq!(point.0.fract(), 0.0, "{}", edge.path_d);
                        }
                    }
                    last = point;
                }
            }
        }
        assert_eq!(
            bus_lane_offsets(TopologyEdgeKind::Exception, false),
            (3.5, 3.5)
        );
        assert_eq!(
            bus_lane_offsets(TopologyEdgeKind::Standby, false),
            (-3.5, -3.5)
        );
        assert!(bus_lane_offsets(TopologyEdgeKind::Exception, true).0 >= 6.0);
        assert!(bus_lane_offsets(TopologyEdgeKind::TwoWay, true).0 <= -6.0);
        // Roomy fit layouts (snap_runs: true, compact: false) also widen bus lanes so
        // parallel active and exception/standby rails never sit 3.5 units apart.
        let roomy_exc = roomy
            .edges
            .iter()
            .find(|e| e.kind == TopologyEdgeKind::Exception && e.path_d.contains(" L "))
            .expect("roomy dense exception bus");
        let v1_exc = v1
            .edges
            .iter()
            .find(|e| e.source == roomy_exc.source && e.target == roomy_exc.target)
            .unwrap();
        assert_ne!(roomy_exc.path_d, v1_exc.path_d);
    }
}
