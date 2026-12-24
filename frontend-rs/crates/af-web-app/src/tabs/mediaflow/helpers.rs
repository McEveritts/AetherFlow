use super::*;
use af_models::api_mediaflow::MediaflowApproveRequest;

pub(super) const DEFAULT_SCAN_DIRECTORY: &str = "/mnt";

/// A media file is being transcoded; scan and idle events carry no file.
pub(super) fn is_running_mediaflow_event(event: &MediaflowProgressEvent) -> bool {
    event.status == "running" && event.file.is_some()
}

pub(super) fn is_terminal_mediaflow_event(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "complete"
            | "completed"
            | "failed"
            | "error"
            | "success"
            | "done"
            | "cancelled"
            | "needs_rescan"
    )
}

pub(super) fn queue_status_tone(status: &str) -> &'static str {
    match status {
        // Green means the work is running or done, amber means a person has to
        // act, rose means it broke; everything else is a plain fact.
        "COMPLETED" | "PROCESSING" => "success",
        "FAILED" => "danger",
        "STALLED" => "warning",
        "PENDING_APPROVAL" | "NEEDS_RESCAN" => "warning",
        "APPROVED" | "CANCELLED" => "muted",
        _ => "",
    }
}

pub(super) fn short_source_fingerprint(fingerprint: &str) -> Option<String> {
    let raw = fingerprint.trim();
    if raw.is_empty() {
        return None;
    }
    let trimmed = raw.strip_prefix("v1:").unwrap_or(raw);
    if let Some(hex_part) = trimmed.strip_prefix("sha256:") {
        let short: String = hex_part.chars().take(12).collect();
        return Some(format!("sha256:{short}"));
    }
    Some(trimmed.chars().take(16).collect())
}

/// Approvals name the source the operator reviewed, so a file replaced since then is refused.
/// Rows from before source identity checks have no fingerprint and send no body.
pub(super) fn decision_endpoint_and_payload(
    verb: &str,
    row: &MediaflowQueueItem,
) -> (String, Option<Value>) {
    let id = row.id;
    if verb == "approve" {
        let fingerprint = row.source_fingerprint.trim();
        (
            format!("/api/v1/admin/mediaflow/approve/{id}"),
            (!fingerprint.is_empty()).then(|| {
                json!(MediaflowApproveRequest {
                    source_fingerprint: Some(fingerprint.to_string()),
                })
            }),
        )
    } else {
        (format!("/api/v1/admin/mediaflow/decline/{id}"), None)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct QueueSummary {
    pub queued: usize,
    pub pending: usize,
    pub processing: usize,
    pub saved_bytes: f64,
}

impl QueueSummary {
    pub fn from_jobs(jobs: &[MediaflowQueueItem]) -> Self {
        let with_status = |status: &str| jobs.iter().filter(|job| job.status == status).count();
        Self {
            queued: jobs.len(),
            pending: with_status("PENDING_APPROVAL"),
            processing: with_status("PROCESSING"),
            saved_bytes: jobs
                .iter()
                .filter(|job| job.status == "COMPLETED")
                .map(|job| (job.original_size as f64 - job.new_size as f64).max(0.0))
                .sum(),
        }
    }
}

pub(super) const STAGES: [(&str, &[&str]); 5] = [
    ("1 · Request", &["jellyseerr", "overseerr", "ombi", "seer"]),
    ("2 · Indexer", &["prowlarr", "jackett"]),
    (
        "3 · Downloader",
        &["qbittorrent", "sabnzbd", "nzbget", "transmission", "deluge"],
    ),
    (
        "4 · Automation / Import",
        &["sonarr", "radarr", "lidarr", "bazarr"],
    ),
    ("5 · Media Server", &["jellyfin", "plex", "emby"]),
];
/// What this page needs from a `/auth/services` row, whose full type belongs to Services.
struct ServiceFacts<'a> {
    id: &'a str,
    status: &'a str,
    installed: Option<bool>,
    wired: Option<bool>,
    has_key: bool,
}

impl<'a> ServiceFacts<'a> {
    fn read(service: &'a Value) -> Self {
        let text = |key: &str| service[key].as_str().unwrap_or_default();
        Self {
            id: text("id"),
            status: text("status"),
            installed: service["installed"].as_bool(),
            wired: service["wired"]
                .as_bool()
                .or_else(|| service["auto_configured"].as_bool()),
            has_key: !text("api_key").is_empty(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct StageService {
    pub service: Value,
    pub has_blueprint: bool,
    pub wired: Option<bool>,
    pub has_key: bool,
    pub running: bool,
    pub issue: Option<String>,
}

impl StageService {
    pub fn new(service: &Value, blueprints: &Value) -> Self {
        let facts = ServiceFacts::read(service);
        let blueprint = blueprints["blueprints"].as_array().and_then(|all| {
            all.iter().find(|entry| {
                let spec = entry.get("blueprint").unwrap_or(entry);
                spec["app_name"] == facts.id || spec["appName"] == facts.id
            })
        });
        let wired = facts
            .wired
            .or_else(|| blueprint.and_then(|b| b["config_applied"].as_bool()));
        let status = facts.status.to_ascii_lowercase();
        let running = matches!(status.as_str(), "running" | "active");
        let health = service["health"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let issue = if matches!(status.as_str(), "stalled" | "stalleddl") || health == "stalled" {
            Some("Stalled")
        } else if matches!(status.as_str(), "stopped" | "inactive") {
            Some("Stopped")
        } else if matches!(status.as_str(), "failed" | "install_failed") || health == "failed" {
            Some("Failed")
        } else if matches!(health.as_str(), "degraded" | "unhealthy") {
            Some("Degraded")
        } else if af_web_core::topology::is_service_exception(service)
            || service["needs_attention"] == true
        {
            Some("Needs attention")
        } else if !running && !status.is_empty() && status != "installed" {
            Some(facts.status)
        } else if wired == Some(false) {
            Some("API wiring requires configuration")
        } else {
            None
        };
        Self {
            service: service.clone(),
            has_blueprint: blueprint.is_some(),
            has_key: facts.has_key,
            wired,
            running,
            issue: issue.map(str::to_owned),
        }
    }
}

pub(super) fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}
pub(super) fn services(value: &Value) -> Vec<Value> {
    if let Some(entries) = value.as_object() {
        if value["services"].is_array() {
            return json_rows(value);
        }
        return entries
            .iter()
            .filter(|(_, v)| v.is_object())
            .map(|(name, v)| {
                let mut v = v.clone();
                if !v["id"].is_string() {
                    v["id"] = json!(name.to_ascii_lowercase());
                }
                if !v["name"].is_string() {
                    v["name"] = json!(name);
                }
                v
            })
            .collect();
    }
    json_rows(value)
}
pub(super) fn installed(service: &Value) -> bool {
    let facts = ServiceFacts::read(service);
    facts.installed.unwrap_or({
        !matches!(
            facts.status,
            "" | "not_installed" | "not-installed" | "uninstalled" | "available"
        )
    })
}
pub(super) const DOWNLOAD_CLIENT_IDS: &[&str] = &[
    "qbittorrent",
    "sabnzbd",
    "nzbget",
    "transmission",
    "deluge",
    "rtorrent",
];

pub(super) const AUTOMATION_APP_IDS: &[&str] = &[
    "sonarr",
    "radarr",
    "lidarr",
    "prowlarr",
    "bazarr",
    "overseerr",
    "jellyseerr",
];

pub(super) fn pipeline_service_counts(rows: &[Value], ids: &[&str]) -> (usize, usize) {
    let mut active = 0usize;
    let mut installed_count = 0usize;
    for service in rows {
        let id = text(service, "id").to_ascii_lowercase();
        if !ids.contains(&id.as_str()) || !installed(service) {
            continue;
        }
        installed_count += 1;
        if matches!(
            ServiceFacts::read(service)
                .status
                .to_ascii_lowercase()
                .as_str(),
            "running" | "active"
        ) {
            active += 1;
        }
    }
    (active, installed_count)
}

pub(super) fn safe_launch_url_for_server(
    service: &Value,
    settings: &Value,
    is_remote: bool,
) -> Option<String> {
    crate::tabs::services::mediaflow_launch_url_for_server(service, settings, is_remote)
}

#[cfg(test)]
pub(super) fn safe_launch_url(service: &Value) -> Option<String> {
    safe_launch_url_for_server(service, &Value::Null, false)
}
pub(super) fn bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".into();
    }
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let i = ((bytes.ln() / 1024f64.ln()).floor() as usize).min(units.len() - 1);
    format!("{:.1} {}", bytes / 1024f64.powi(i as i32), units[i])
}
