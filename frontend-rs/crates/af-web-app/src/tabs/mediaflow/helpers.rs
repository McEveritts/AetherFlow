use super::*;
use crate::tabs::services::LaunchTarget;
use af_models::api_mediaflow::MediaflowApproveRequest;
use af_models::api_services::{BlueprintStatusView, ServiceStatusItem};
use af_models::api_session::ApiErrorBody;
use af_web_core::api::{decode_json, ApiError};
use af_web_core::topology::is_failing_service;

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
                json_body(&MediaflowApproveRequest {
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
/// One application of the service inventory.
#[derive(Clone, PartialEq)]
pub(super) struct PipelineService {
    /// The name the server lists it under.
    pub name: String,
    /// Its `id` is never blank.
    pub item: ServiceStatusItem,
}

pub(super) fn services(inventory: &ServiceInventory) -> Vec<PipelineService> {
    inventory
        .iter()
        .map(|(name, item)| {
            let mut item = item.clone();
            if item.id.is_empty() {
                item.id = name.to_ascii_lowercase();
            }
            PipelineService {
                name: name.clone(),
                item,
            }
        })
        .collect()
}

impl PipelineService {
    fn is_one_of(&self, ids: &[&str]) -> bool {
        ids.contains(&self.item.id.to_ascii_lowercase().as_str())
    }

    fn installed(&self) -> bool {
        !matches!(
            self.item.status.as_str(),
            "" | "not_installed" | "not-installed" | "uninstalled" | "available"
        )
    }

    fn running(&self) -> bool {
        matches!(
            self.item.status.to_ascii_lowercase().as_str(),
            "running" | "active"
        )
    }

    pub fn launch_url(&self, settings: &Value, is_remote: bool) -> Option<String> {
        LaunchTarget::from(&self.item).url(settings, is_remote)
    }
}

/// An installed application, shown under its pipeline stage.
#[derive(Clone, PartialEq)]
pub(super) struct StageService {
    pub service: PipelineService,
    pub has_blueprint: bool,
    pub running: bool,
    pub issue: Option<String>,
}

pub(super) fn stage_services(
    services: &[PipelineService],
    ids: &[&str],
    blueprints: &[BlueprintStatusView],
) -> Vec<StageService> {
    services
        .iter()
        .filter(|service| service.is_one_of(ids) && service.installed())
        .map(|service| StageService::new(service, blueprints))
        .collect()
}

impl StageService {
    fn new(service: &PipelineService, blueprints: &[BlueprintStatusView]) -> Self {
        let status = service.item.status.to_ascii_lowercase();
        let running = service.running();
        let issue = match status.as_str() {
            "stalled" | "stalleddl" => Some("Stalled"),
            "stopped" | "inactive" => Some("Stopped"),
            "failed" | "install_failed" => Some("Failed"),
            _ if is_failing_service(&service.item) => Some("Needs attention"),
            _ if !running && status != "installed" => Some(service.item.status.as_str()),
            _ => None,
        };
        Self {
            has_blueprint: blueprints
                .iter()
                .any(|entry| entry.blueprint.app_name == service.item.id),
            running,
            issue: issue.map(str::to_owned),
            service: service.clone(),
        }
    }
}

/// What a blueprint sync reported.
#[derive(Debug, PartialEq)]
pub(super) enum SyncReply {
    Done(BlueprintSyncReceipt),
    /// The server made the change, but this build cannot read its answer.
    Unreadable(ApiError),
    Failed {
        message: Option<String>,
        /// Set when the sync stopped partway.
        progress: Option<BlueprintSyncFailure>,
    },
}

pub(super) fn read_sync_reply(ok: bool, body: &str) -> SyncReply {
    let body = serde_json::from_str::<Value>(body).unwrap_or_default();
    if ok {
        return decode_json(body).map_or_else(SyncReply::Unreadable, SyncReply::Done);
    }
    SyncReply::Failed {
        message: ApiErrorBody::from_value(&body).text().map(str::to_owned),
        progress: decode_json::<BlueprintSyncFailure>(body)
            .ok()
            .filter(|failure| !failure.failed_phase.is_empty()),
    }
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

pub(super) fn pipeline_service_counts(rows: &[PipelineService], ids: &[&str]) -> (usize, usize) {
    let installed = || {
        rows.iter()
            .filter(|service| service.is_one_of(ids) && service.installed())
    };
    let active = installed().filter(|service| service.running()).count();
    (active, installed().count())
}

pub(super) fn bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes <= 0.0 {
        return "0 B".into();
    }
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let i = ((bytes.ln() / 1024f64.ln()).floor() as usize).min(units.len() - 1);
    format!("{:.1} {}", bytes / 1024f64.powi(i as i32), units[i])
}
