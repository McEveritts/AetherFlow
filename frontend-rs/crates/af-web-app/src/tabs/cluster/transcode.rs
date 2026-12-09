//! Distributed multi-app transcoding (`/?tab=cluster`, design file 50):
//! per-app offload toggles & status (Jellyfin, Silo), local transcode worker service toggle,
//! `jellyfin-ffmpeg` version alignment table with local/proxied **Update to match** triggers,
//! per-worker capability/grant-gated configuration cards with path-parity testing, and recent
//! transcode job history over local same-origin `/api/v1/admin/peers/transcode`.

use super::peers::{
    compatibility_presentation, status_presentation, supports_transcode, v2_tone, PeerLinkView,
};
use super::storage::{focused_element, save_may_move_focus};
use super::{
    local_same_origin_post, peer_api_request, peer_package_update_path, PeerApiError,
    PeerErrorAlert, PEER_TRANSCODE_PATH,
};
use crate::state::{app, owned_resource_reads, run_resource_read, ResourceReads};
use crate::tabs::busy::{SetBusyGuard, ValueBusyGuard};
use crate::tabs::l10n::{tt, tt_with, ActionMenu, EmptyState};
use af_models::transcode_apps::TranscodeAppId;
use af_web_core::charts::{format_duration_span, parse_utc_timestamp_str_ms};
use af_web_core::i18n::{translate, translate_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use wasm_bindgen_futures::spawn_local;

pub const WORKER_WEIGHT_MIN: u32 = 1;
pub const WORKER_WEIGHT_MAX: u32 = 100;
pub const WORKER_MAX_JOBS_MIN: u32 = 1;
pub const WORKER_MAX_JOBS_MAX: u32 = 64;
pub const LOCAL_MAX_JOBS_MIN: u32 = 1;
pub const LOCAL_MAX_JOBS_MAX: u32 = 64;
pub const DEFAULT_LOCAL_MAX_JOBS: u32 = 2;
pub const DEFAULT_DISPATCH_POLICY: &str = "remote_first";
pub const VALID_DISPATCH_POLICIES: [&str; 3] = ["remote_first", "local_first", "balanced"];

fn default_local_max_jobs() -> u32 {
    DEFAULT_LOCAL_MAX_JOBS
}

pub fn normalize_dispatch_policy(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local_first" => "local_first",
        "balanced" => "balanced",
        _ => DEFAULT_DISPATCH_POLICY,
    }
}

pub fn dispatch_policy_label_key(raw: &str) -> &'static str {
    match normalize_dispatch_policy(raw) {
        "local_first" => "Cluster.transcodeDispatchPolicyLocalFirst",
        "balanced" => "Cluster.transcodeDispatchPolicyBalanced",
        _ => "Cluster.transcodeDispatchPolicyRemoteFirst",
    }
}

/// Summary published by [`TranscodeSection`] for the Cluster top summary strip tiles.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TranscodeStripSummary {
    pub dispatch_enabled: bool,
    pub dispatcher_active: bool,
    pub policy_key: &'static str,
    pub active_jobs: u32,
    pub job_slots: u32,
    pub eligible_workers: u32,
    pub total_workers: u32,
}

pub fn compute_strip_summary(cfg: &TranscodeConfigResponse) -> TranscodeStripSummary {
    let split_local_pools = matches!(
        (cfg.local_active_gpu_jobs, cfg.local_active_cpu_jobs),
        (Some(_), Some(_))
    ) || cfg.local_max_cpu_jobs > 0;
    let local_active = match (cfg.local_active_gpu_jobs, cfg.local_active_cpu_jobs) {
        (Some(gpu), Some(cpu)) => cfg.local_active_jobs.max(gpu.saturating_add(cpu)),
        _ => cfg.local_active_jobs,
    };
    let local_slots = if split_local_pools {
        effective_local_max_jobs(cfg.local_max_jobs)
            .saturating_add(effective_local_max_cpu_jobs(cfg))
    } else {
        effective_local_max_jobs(cfg.local_max_jobs)
    };
    let worker_active = cfg
        .workers
        .iter()
        .filter(|worker| worker.enabled)
        .fold(0u32, |acc, worker| acc.saturating_add(worker.active_jobs));
    let worker_slots = cfg
        .workers
        .iter()
        .filter(|worker| worker.enabled)
        .fold(0u32, |acc, worker| acc.saturating_add(worker.max_jobs));
    let eligible_workers = cfg
        .workers
        .iter()
        .filter(|worker| worker.enabled && worker.eligible)
        .count() as u32;

    let dispatch_enabled = cfg.enabled || cfg.apps.iter().any(|app| app.enabled);

    TranscodeStripSummary {
        dispatch_enabled,
        dispatcher_active: cfg.dispatcher_active,
        policy_key: dispatch_policy_label_key(&cfg.dispatch_policy),
        active_jobs: worker_active.saturating_add(local_active),
        job_slots: worker_slots.saturating_add(local_slots),
        eligible_workers,
        total_workers: cfg.workers.len() as u32,
    }
}

pub fn effective_local_max_jobs(raw: u32) -> u32 {
    if raw == 0 {
        DEFAULT_LOCAL_MAX_JOBS
    } else {
        raw.clamp(LOCAL_MAX_JOBS_MIN, LOCAL_MAX_JOBS_MAX)
    }
}

/// Effective controller CPU job cap. Servers that predate separate caps omit it (`0`), and the
/// CPU cap then follows the GPU cap (`local_max_jobs`), matching the server's own fallback.
pub fn effective_local_max_cpu_jobs(cfg: &TranscodeConfigResponse) -> u32 {
    if cfg.local_max_cpu_jobs == 0 {
        effective_local_max_jobs(cfg.local_max_jobs)
    } else {
        cfg.local_max_cpu_jobs
            .clamp(LOCAL_MAX_JOBS_MIN, LOCAL_MAX_JOBS_MAX)
    }
}

fn deserialize_opt_string_or_number<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    match opt {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(Value::Number(num)) => Ok(Some(num.to_string())),
        Some(other) => Ok(Some(other.to_string())),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeRenderNodeView {
    pub path: String,
    pub vendor_id: Option<String>,
    pub vendor: Option<String>,
    #[serde(default)]
    pub vaapi_driver: Option<String>,
    #[serde(default)]
    pub vaapi_decode_codecs: Vec<String>,
    #[serde(default)]
    pub vaapi_encode_codecs: Vec<String>,
    #[serde(default)]
    pub supports_vpp: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTranscodeInfoView {
    pub server_name: String,
    pub ffmpeg_version: Option<String>,
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    pub encoders: Vec<String>,
    pub render_nodes: Vec<TranscodeRenderNodeView>,
    pub primary_render_node: Option<String>,
    pub transcoding_temp_path: Option<String>,
    pub tmp_dir: Option<String>,
    #[serde(default)]
    pub hw_decoders: Vec<String>,
    #[serde(default)]
    pub hw_encoders_verified: bool,
    #[serde(default)]
    pub adapt_backend_mode: Option<String>,
    #[serde(default)]
    pub cpu_usage_pct: Option<f64>,
    #[serde(default)]
    pub gpu_usage_pct: Option<f64>,
    #[serde(default)]
    pub vulkan_compute: Option<bool>,
    #[serde(default)]
    pub vulkan_device: Option<String>,
    #[serde(default)]
    pub vulkan_video: Option<bool>,
    #[serde(default)]
    pub vulkan_video_decode_codecs: Vec<String>,
    #[serde(default)]
    pub vulkan_video_encode_codecs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeWorkerView {
    pub link_id: String,
    pub peer_name: String,
    pub link_state: String,
    pub compatibility: String,
    pub supports_transcode: bool,
    pub has_transcode_write_grant: bool,
    pub has_updates_write_grant: bool,
    pub enabled: bool,
    pub eligible: bool,
    pub ineligible_reason: Option<String>,
    pub weight: u32,
    pub max_jobs: u32,
    pub active_jobs: u32,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_number")]
    pub unhealthy_until: Option<String>,
    pub ffmpeg_version: Option<String>,
    pub package_version: Option<String>,
    pub ffmpeg_mismatch: bool,
    pub ffmpeg_mismatch_message: Option<String>,
    pub align_target: Option<String>,
    pub encoders: Vec<String>,
    pub render_node: Option<String>,
    pub parity_ok: bool,
    pub parity_error: Option<String>,
    #[serde(default)]
    pub hw_decoders: Vec<String>,
    #[serde(default)]
    pub hw_encoders_verified: bool,
    #[serde(default)]
    pub adapt_backend_mode: Option<String>,
    #[serde(default)]
    pub cpu_usage_pct: Option<f64>,
    #[serde(default)]
    pub gpu_usage_pct: Option<f64>,
    #[serde(default)]
    pub rtt_ms: Option<f64>,
    #[serde(default)]
    pub vulkan_compute: Option<bool>,
    #[serde(default)]
    pub vulkan_device: Option<String>,
    #[serde(default)]
    pub vulkan_video: Option<bool>,
    #[serde(default)]
    pub vulkan_video_decode_codecs: Vec<String>,
    #[serde(default)]
    pub vulkan_video_encode_codecs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeAppStatusView {
    pub app: String,
    pub display_name: String,
    pub installed: bool,
    pub enabled: bool,
    pub shim_active: bool,
    pub transcode_dir: Option<String>,
    pub restart_required: bool,
    pub env_access_issue: Option<String>,
    pub shim_access_issue: Option<String>,
    pub running_ffmpeg: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeJobView {
    pub id: String,
    pub link_id: Option<String>,
    pub peer_name: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub exit_code: Option<i32>,
    pub request_id: Option<String>,
    pub ran_locally: bool,
    #[serde(default)]
    pub source_app: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParityTestResultView {
    pub link_id: String,
    pub ok: bool,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodeConfigResponse {
    pub enabled: bool,
    pub worker_service_enabled: bool,
    pub worker_service_active: bool,
    pub dispatcher_active: bool,
    pub dispatcher_socket: String,
    pub shim_installed: bool,
    pub shim_path: String,
    pub jellyfin_dropin_enabled: bool,
    pub jellyfin_reported_ffmpeg: Option<String>,
    /// ffmpeg path the running Jellyfin process was started with.
    pub jellyfin_running_ffmpeg: Option<String>,
    /// Why the `jellyfin` user cannot execute the shim, when it cannot.
    pub shim_access_issue: Option<String>,
    /// Transcode environment file path configured for the shim/worker, when configured.
    #[serde(default)]
    pub transcode_env_path: Option<String>,
    /// Why the `jellyfin` user cannot read `transcode.env`, when it cannot.
    #[serde(default)]
    pub transcode_env_access_issue: Option<String>,
    /// `true` when the updated drop-in is installed on disk, but Jellyfin has not been restarted yet.
    #[serde(default)]
    pub jellyfin_restart_required: bool,
    #[serde(default)]
    pub api_restart_scheduled: bool,
    #[serde(default)]
    pub dispatch_policy: String,
    /// Cap on concurrent local GPU (hardware) jobs on this server.
    #[serde(default = "default_local_max_jobs")]
    pub local_max_jobs: u32,
    /// Cap on concurrent local CPU jobs (software and Live TV); `0` from older servers.
    #[serde(default)]
    pub local_max_cpu_jobs: u32,
    #[serde(default)]
    pub local_active_jobs: u32,
    /// Live local GPU / CPU job counts; `None` from older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_active_gpu_jobs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_active_cpu_jobs: Option<u32>,
    #[serde(default)]
    pub apps: Vec<TranscodeAppStatusView>,
    pub local: LocalTranscodeInfoView,
    pub workers: Vec<TranscodeWorkerView>,
    pub recent_jobs: Vec<TranscodeJobView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parity_result: Option<ParityTestResultView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTranscodeAppRequest {
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTranscodeWorkerRequest {
    pub link_id: String,
    pub enabled: bool,
    pub weight: u32,
    pub max_jobs: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTranscodeConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<BTreeMap<String, UpdateTranscodeAppRequest>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_service_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_max_jobs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_max_cpu_jobs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<Vec<UpdateTranscodeWorkerRequest>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_parity_test_link_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlignAction {
    None,
    UpdateLocal {
        path: String,
    },
    UpdatePeer {
        link_id: String,
        peer_name: String,
        path: String,
    },
    DisabledMissingUpdatesGrant {
        peer_name: String,
        reason_key: &'static str,
    },
    DisabledLinkUnavailable {
        peer_name: String,
        reason_key: &'static str,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerDraft {
    pub enabled: bool,
    pub weight_input: String,
    pub max_jobs_input: String,
}

impl WorkerDraft {
    pub fn from_worker(worker: &TranscodeWorkerView) -> Self {
        let weight = worker.weight.clamp(WORKER_WEIGHT_MIN, WORKER_WEIGHT_MAX);
        let max_jobs = worker
            .max_jobs
            .clamp(WORKER_MAX_JOBS_MIN, WORKER_MAX_JOBS_MAX);
        Self {
            enabled: worker.enabled,
            weight_input: weight.to_string(),
            max_jobs_input: max_jobs.to_string(),
        }
    }

    pub fn is_dirty(&self, worker: &TranscodeWorkerView) -> bool {
        self.enabled != worker.enabled
            || self.weight_input.trim() != worker.weight.to_string()
            || self.max_jobs_input.trim() != worker.max_jobs.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchPolicyDraft {
    pub dispatch_policy: String,
    /// Local GPU (hardware) job cap input.
    pub local_max_jobs_input: String,
    /// Local CPU (software and Live TV) job cap input.
    pub local_max_cpu_jobs_input: String,
}

impl Default for DispatchPolicyDraft {
    fn default() -> Self {
        Self {
            dispatch_policy: DEFAULT_DISPATCH_POLICY.to_string(),
            local_max_jobs_input: DEFAULT_LOCAL_MAX_JOBS.to_string(),
            local_max_cpu_jobs_input: DEFAULT_LOCAL_MAX_JOBS.to_string(),
        }
    }
}

impl DispatchPolicyDraft {
    pub fn from_config(cfg: &TranscodeConfigResponse) -> Self {
        Self {
            dispatch_policy: normalize_dispatch_policy(&cfg.dispatch_policy).to_string(),
            local_max_jobs_input: effective_local_max_jobs(cfg.local_max_jobs).to_string(),
            local_max_cpu_jobs_input: effective_local_max_cpu_jobs(cfg).to_string(),
        }
    }

    pub fn is_dirty(&self, cfg: &TranscodeConfigResponse) -> bool {
        self.dispatch_policy.trim() != normalize_dispatch_policy(&cfg.dispatch_policy)
            || self.local_max_jobs_input.trim()
                != effective_local_max_jobs(cfg.local_max_jobs).to_string()
            || self.local_max_cpu_jobs_input.trim() != effective_local_max_cpu_jobs(cfg).to_string()
    }
}

/// Pure view-model state container for [`TranscodeSection`].
/// Preserves unsaved per-worker and dispatch-policy edits across 10-second background
/// refreshes while syncing clean drafts and clearing state cleanly on session-epoch changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranscodeSectionState {
    pub config: Option<TranscodeConfigResponse>,
    pub dispatch_draft: DispatchPolicyDraft,
    pub dispatch_dirty: bool,
    pub drafts: BTreeMap<String, WorkerDraft>,
    pub dirty_workers: BTreeSet<String>,
    pub parity_results: BTreeMap<String, ParityTestResultView>,
}

impl TranscodeSectionState {
    pub fn reset(&mut self) {
        self.config = None;
        self.dispatch_draft = DispatchPolicyDraft::default();
        self.dispatch_dirty = false;
        self.drafts.clear();
        self.dirty_workers.clear();
        self.parity_results.clear();
    }

    pub fn apply_loaded(&mut self, resp: TranscodeConfigResponse) {
        if let Some(parity) = resp.parity_result.clone() {
            if !parity.link_id.trim().is_empty() {
                self.parity_results.insert(parity.link_id.clone(), parity);
            }
        }
        let valid_ids: BTreeSet<String> = resp
            .workers
            .iter()
            .map(|worker| worker.link_id.clone())
            .collect();
        self.drafts.retain(|id, _| valid_ids.contains(id));
        self.dirty_workers.retain(|id| valid_ids.contains(id));
        self.parity_results.retain(|id, _| valid_ids.contains(id));

        for worker in &resp.workers {
            if !self.dirty_workers.contains(&worker.link_id)
                || !self.drafts.contains_key(&worker.link_id)
            {
                self.drafts
                    .insert(worker.link_id.clone(), WorkerDraft::from_worker(worker));
            }
        }
        if !self.dispatch_dirty {
            self.dispatch_draft = DispatchPolicyDraft::from_config(&resp);
        }
        self.config = Some(resp);
    }

    pub fn apply_worker_saved(&mut self, saved_link_id: &str, resp: TranscodeConfigResponse) {
        self.dirty_workers.remove(saved_link_id);
        self.apply_loaded(resp);
    }

    pub fn apply_policy_saved(&mut self, resp: TranscodeConfigResponse) {
        self.dispatch_dirty = false;
        self.apply_loaded(resp);
    }

    pub fn update_dispatch_draft(&mut self, mutate: impl FnOnce(&mut DispatchPolicyDraft)) {
        mutate(&mut self.dispatch_draft);
        self.dispatch_dirty = match self.config.as_ref() {
            Some(cfg) => self.dispatch_draft.is_dirty(cfg),
            None => true,
        };
    }

    pub fn is_dispatch_dirty(&self) -> bool {
        self.dispatch_dirty
    }

    pub fn update_worker_draft(&mut self, link_id: &str, mutate: impl FnOnce(&mut WorkerDraft)) {
        let existing_worker = self
            .config
            .as_ref()
            .and_then(|cfg| cfg.workers.iter().find(|w| w.link_id == link_id))
            .cloned();
        let entry = self.drafts.entry(link_id.to_string()).or_insert_with(|| {
            existing_worker
                .as_ref()
                .map(WorkerDraft::from_worker)
                .unwrap_or_default()
        });
        mutate(entry);
        match existing_worker {
            Some(worker) if entry.is_dirty(&worker) => {
                self.dirty_workers.insert(link_id.to_string());
            }
            Some(_) => {
                self.dirty_workers.remove(link_id);
            }
            None => {
                self.dirty_workers.insert(link_id.to_string());
            }
        }
    }

    pub fn draft_for(&self, worker: &TranscodeWorkerView) -> WorkerDraft {
        self.drafts
            .get(&worker.link_id)
            .cloned()
            .unwrap_or_else(|| WorkerDraft::from_worker(worker))
    }

    pub fn is_worker_dirty(&self, link_id: &str) -> bool {
        self.dirty_workers.contains(link_id)
    }
}

pub fn parse_worker_weight(raw: &str) -> Result<u32, &'static str> {
    let trimmed = raw.trim();
    let value = trimmed
        .parse::<u32>()
        .map_err(|_| "Cluster.transcodeValidationWeightRange")?;
    if (WORKER_WEIGHT_MIN..=WORKER_WEIGHT_MAX).contains(&value) {
        Ok(value)
    } else {
        Err("Cluster.transcodeValidationWeightRange")
    }
}

pub fn parse_worker_max_jobs(raw: &str) -> Result<u32, &'static str> {
    let trimmed = raw.trim();
    let value = trimmed
        .parse::<u32>()
        .map_err(|_| "Cluster.transcodeValidationMaxJobsRange")?;
    if (WORKER_MAX_JOBS_MIN..=WORKER_MAX_JOBS_MAX).contains(&value) {
        Ok(value)
    } else {
        Err("Cluster.transcodeValidationMaxJobsRange")
    }
}

fn parse_local_job_cap(raw: &str, error_key: &'static str) -> Result<u32, &'static str> {
    let value = raw.trim().parse::<u32>().map_err(|_| error_key)?;
    if (LOCAL_MAX_JOBS_MIN..=LOCAL_MAX_JOBS_MAX).contains(&value) {
        Ok(value)
    } else {
        Err(error_key)
    }
}

pub fn parse_local_max_jobs(raw: &str) -> Result<u32, &'static str> {
    parse_local_job_cap(raw, "Cluster.transcodeValidationLocalMaxJobsRange")
}

pub fn parse_local_max_cpu_jobs(raw: &str) -> Result<u32, &'static str> {
    parse_local_job_cap(raw, "Cluster.transcodeValidationLocalMaxCpuJobsRange")
}

pub fn build_update_dispatch_policy_request(
    policy: &str,
    local_max_jobs_raw: &str,
    local_max_cpu_jobs_raw: &str,
) -> Result<UpdateTranscodeConfigRequest, &'static str> {
    let trimmed_policy = policy.trim();
    if !VALID_DISPATCH_POLICIES.contains(&trimmed_policy) {
        return Err("Cluster.transcodeValidationDispatchPolicyInvalid");
    }
    let local_max_jobs = parse_local_max_jobs(local_max_jobs_raw)?;
    let local_max_cpu_jobs = parse_local_max_cpu_jobs(local_max_cpu_jobs_raw)?;
    Ok(UpdateTranscodeConfigRequest {
        dispatch_policy: Some(trimmed_policy.to_string()),
        local_max_jobs: Some(local_max_jobs),
        local_max_cpu_jobs: Some(local_max_cpu_jobs),
        ..Default::default()
    })
}

/// Text for the local-capacity tag: per-resource counts when the server reports them, else the
/// single total from older servers.
pub fn local_active_jobs_tag(locale: &str, cfg: &TranscodeConfigResponse) -> String {
    let gpu_max = effective_local_max_jobs(cfg.local_max_jobs).to_string();
    match (cfg.local_active_gpu_jobs, cfg.local_active_cpu_jobs) {
        (Some(gpu), Some(cpu)) => {
            let gpu = gpu.to_string();
            let cpu = cpu.to_string();
            let cpu_max = effective_local_max_cpu_jobs(cfg).to_string();
            translate_with(
                locale,
                "Cluster.transcodeLocalActiveJobsByResourceBadge",
                &[
                    ("gpu", &gpu),
                    ("gpuMax", &gpu_max),
                    ("cpu", &cpu),
                    ("cpuMax", &cpu_max),
                ],
            )
        }
        _ => {
            let active = cfg.local_active_jobs.to_string();
            translate_with(
                locale,
                "Cluster.transcodeLocalActiveJobsBadge",
                &[("active", &active), ("max", &gpu_max)],
            )
        }
    }
}

pub fn format_load_summary(
    locale: &str,
    cpu_usage_pct: Option<f64>,
    gpu_usage_pct: Option<f64>,
    rtt_ms: Option<f64>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(cpu) = cpu_usage_pct.filter(|v| v.is_finite() && *v >= 0.0) {
        let pct = cpu.clamp(0.0, 100.0).round() as u32;
        let label = translate(locale, "Cluster.transcodeTelemetryCpuLabel");
        parts.push(format!("{label} {pct}%"));
    }
    if let Some(gpu) = gpu_usage_pct.filter(|v| v.is_finite() && *v >= 0.0) {
        let pct = gpu.clamp(0.0, 100.0).round() as u32;
        let label = translate(locale, "Cluster.transcodeTelemetryGpuLabel");
        parts.push(format!("{label} {pct}%"));
    }
    if let Some(rtt) = rtt_ms.filter(|v| v.is_finite() && *v >= 0.0) {
        let ms = if rtt < 10.0 {
            format!("{rtt:.1}")
        } else {
            format!("{:.0}", rtt.round())
        };
        parts.push(format!("{ms} ms"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Returns a human-readable app display name, preferring the backend-supplied display name,
/// then the shared `af-models` descriptor, then a capitalized fallback for future apps.
pub fn app_display_name(app: &str, explicit_display_name: Option<&str>) -> String {
    if let Some(name) = explicit_display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name.to_string();
    }
    let normalized = app.trim().to_ascii_lowercase();
    if let Some(id) = TranscodeAppId::parse(&normalized) {
        return id.descriptor().display_name.to_string();
    }
    let trimmed = app.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Returns the canonical systemd service unit for a registered app when known.
pub fn app_service_unit(app: &str) -> Option<&'static str> {
    TranscodeAppId::parse(&app.trim().to_ascii_lowercase()).map(|id| id.descriptor().service_unit)
}

/// Formats a recent-job `source_app` identifier into a badge label, or `None` for legacy/unattributed jobs.
pub fn format_job_source_app(source_app: Option<&str>) -> Option<String> {
    let raw = source_app.map(str::trim).filter(|s| !s.is_empty())?;
    Some(app_display_name(raw, None))
}

/// Returns per-app transcode status cards, synthesizing a legacy Jellyfin card when talking to
/// older servers that omit the `apps` array.
pub fn effective_transcode_apps(cfg: &TranscodeConfigResponse) -> Vec<TranscodeAppStatusView> {
    if !cfg.apps.is_empty() {
        return cfg.apps.clone();
    }
    let shim_path = cfg.shim_path.trim();
    let shim_active = cfg
        .jellyfin_running_ffmpeg
        .as_deref()
        .map(str::trim)
        .is_some_and(|path| !path.is_empty() && !shim_path.is_empty() && path == shim_path);
    vec![TranscodeAppStatusView {
        app: TranscodeAppId::Jellyfin.as_str().to_string(),
        display_name: TranscodeAppId::Jellyfin
            .descriptor()
            .display_name
            .to_string(),
        installed: true,
        enabled: cfg.jellyfin_dropin_enabled || cfg.enabled,
        shim_active,
        transcode_dir: cfg
            .local
            .transcoding_temp_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        restart_required: cfg.jellyfin_restart_required,
        env_access_issue: cfg.transcode_env_access_issue.clone(),
        shim_access_issue: cfg.shim_access_issue.clone(),
        running_ffmpeg: cfg.jellyfin_running_ffmpeg.clone(),
    }]
}

/// Returns `true` when the app's offload switch may be toggled (uninstalled apps cannot be enabled,
/// though an already-enabled app may always be turned off).
pub fn can_toggle_app(app: &TranscodeAppStatusView) -> bool {
    app.installed || app.enabled
}

/// Returns `(translation_key, v2_tone)` for an app card's shim/offload status badge.
pub fn app_shim_status_presentation(app: &TranscodeAppStatusView) -> (&'static str, &'static str) {
    if !app.installed {
        ("Cluster.transcodeAppNotInstalled", "idle")
    } else if app.shim_active {
        ("Cluster.transcodeAppShimActive", "ok")
    } else if app.restart_required {
        ("Cluster.transcodeAppRestartRequiredBadge", "warn")
    } else if app.enabled {
        ("Cluster.transcodeAppShimInactive", "warn")
    } else {
        ("Cluster.transcodeAppOffloadOff", "idle")
    }
}

/// Per-app shim/configuration problem surfaced as an inline warning callout on that app's card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppShimProblem {
    NotRunnable(String),
    RestartRequired(Option<String>),
    OtherFfmpeg(String),
    EnvNotReadable(String),
}

/// Collects active shim, restart, and environment-file problems for a single app card.
pub fn app_shim_problems(app: &TranscodeAppStatusView, shim_path: &str) -> Vec<AppShimProblem> {
    let mut problems = Vec::new();
    let trimmed_shim = shim_path.trim();
    let running = app
        .running_ffmpeg
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if app.enabled {
        if let Some(reason) = app
            .shim_access_issue
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            problems.push(AppShimProblem::NotRunnable(reason.to_string()));
        }
    }

    if app.restart_required {
        problems.push(AppShimProblem::RestartRequired(running.map(str::to_string)));
    } else if app.enabled && !app.shim_active {
        if let Some(path) = running.filter(|path| trimmed_shim.is_empty() || *path != trimmed_shim)
        {
            problems.push(AppShimProblem::OtherFfmpeg(path.to_string()));
        }
    }

    if app.enabled {
        if let Some(reason) = app
            .env_access_issue
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            problems.push(AppShimProblem::EnvNotReadable(reason.to_string()));
        }
    }

    problems
}

/// Renders a localized warning message for a per-app [`AppShimProblem`].
pub fn format_app_shim_problem(
    locale: &str,
    app: &TranscodeAppStatusView,
    problem: &AppShimProblem,
) -> String {
    let name = app_display_name(&app.app, Some(&app.display_name));
    let unit = app_service_unit(&app.app).unwrap_or(name.as_str());
    match problem {
        AppShimProblem::NotRunnable(reason) => translate_with(
            locale,
            "Cluster.transcodeAppShimNotRunnable",
            &[("app", &name), ("reason", reason.trim_end_matches('.'))],
        ),
        AppShimProblem::RestartRequired(Some(path)) => translate_with(
            locale,
            "Cluster.transcodeAppRestartRequired",
            &[("app", &name), ("path", path), ("unit", unit)],
        ),
        AppShimProblem::RestartRequired(None) => translate_with(
            locale,
            "Cluster.transcodeAppRestartRequiredNoPath",
            &[("app", &name), ("unit", unit)],
        ),
        AppShimProblem::OtherFfmpeg(path) => translate_with(
            locale,
            "Cluster.transcodeAppFfmpegMismatch",
            &[("app", &name), ("path", path)],
        ),
        AppShimProblem::EnvNotReadable(reason) => translate_with(
            locale,
            "Cluster.transcodeAppEnvNotReadable",
            &[("app", &name), ("reason", reason.trim_end_matches('.'))],
        ),
    }
}

/// Surfaces `transcode.env` permission warnings on worker-only hosts where no enabled app card
/// already reports an environment-file access issue.
pub fn worker_only_env_access_issue(cfg: &TranscodeConfigResponse) -> Option<String> {
    if !cfg.worker_service_enabled {
        return None;
    }
    let reason = cfg
        .transcode_env_access_issue
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let already_shown = effective_transcode_apps(cfg).iter().any(|app| {
        app.enabled
            && app
                .env_access_issue
                .as_deref()
                .map(str::trim)
                .is_some_and(|issue| !issue.is_empty())
    });
    (!already_shown).then(|| reason.to_string())
}

/// A problem that keeps Jellyfin or the local worker from using distributed transcode config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JellyfinShimProblem {
    /// The `jellyfin` user cannot execute the shim.
    NotRunnable(String),
    /// The updated drop-in is installed on disk, but Jellyfin has not been restarted yet.
    RestartRequired(String),
    /// Jellyfin is running a different ffmpeg binary.
    OtherFfmpeg(String),
    /// The `jellyfin` user cannot read `transcode.env`.
    EnvNotReadable(String),
}

/// Reports shim problems while the Jellyfin drop-in is enabled, and `transcode.env` permission
/// issues whenever either the Jellyfin drop-in or the worker service is enabled.
pub fn jellyfin_shim_problem(cfg: &TranscodeConfigResponse) -> Option<JellyfinShimProblem> {
    if cfg.jellyfin_dropin_enabled {
        if let Some(reason) = cfg
            .shim_access_issue
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(JellyfinShimProblem::NotRunnable(reason.to_string()));
        }
        if cfg.jellyfin_restart_required {
            let path = cfg
                .jellyfin_running_ffmpeg
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("/usr/lib/jellyfin-ffmpeg/ffmpeg");
            return Some(JellyfinShimProblem::RestartRequired(path.to_string()));
        }
        if let Some(path) = cfg
            .jellyfin_running_ffmpeg
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty() && *path != cfg.shim_path.trim())
        {
            return Some(JellyfinShimProblem::OtherFfmpeg(path.to_string()));
        }
    }
    if cfg.jellyfin_dropin_enabled || cfg.worker_service_enabled {
        if let Some(reason) = cfg
            .transcode_env_access_issue
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(JellyfinShimProblem::EnvNotReadable(reason.to_string()));
        }
    }
    None
}

pub fn adapt_backend_badge_key(mode: Option<&str>) -> Option<&'static str> {
    match mode.map(|m| m.trim().to_ascii_lowercase()).as_deref() {
        Some("gpu" | "cross_gpu") => Some("Cluster.transcodeAdaptBadgeGpu"),
        Some("prefer_qsv") => Some("Cluster.transcodeAdaptBadgePreferQsv"),
        Some("all" | "gpu_and_cpu") => Some("Cluster.transcodeAdaptBadgeAll"),
        _ => None,
    }
}

pub fn format_vulkan_compute_tooltip(device: Option<&str>) -> Option<String> {
    device
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn format_vulkan_video_tooltip(
    decode_codecs: &[String],
    encode_codecs: &[String],
) -> Option<String> {
    let mut parts = Vec::new();
    let decode: Vec<&str> = decode_codecs
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !decode.is_empty() {
        parts.push(format!("dec: {}", decode.join(", ")));
    }
    let encode: Vec<&str> = encode_codecs
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !encode.is_empty() {
        parts.push(format!("enc: {}", encode.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn build_toggle_enabled_request(enabled: bool) -> UpdateTranscodeConfigRequest {
    UpdateTranscodeConfigRequest {
        enabled: Some(enabled),
        ..Default::default()
    }
}

/// Builds a `PUT /api/v1/admin/peers/transcode` body to toggle offloading for a single app.
///
/// - When the backend advertises `apps` (`backend_supports_apps == true`), sends the `apps` map
///   and also populates the legacy `enabled` field for `jellyfin` for mixed-version safety.
/// - When talking to an older backend that omits `apps`, sends only the legacy `enabled` field
///   for `jellyfin` so `#[serde(deny_unknown_fields)]` on older servers stays satisfied.
pub fn build_toggle_app_request(
    app_id: &str,
    enabled: bool,
    backend_supports_apps: bool,
) -> UpdateTranscodeConfigRequest {
    let normalized = app_id.trim().to_ascii_lowercase();
    if !backend_supports_apps && normalized == TranscodeAppId::Jellyfin.as_str() {
        return build_toggle_enabled_request(enabled);
    }
    let mut apps = BTreeMap::new();
    apps.insert(normalized.clone(), UpdateTranscodeAppRequest { enabled });
    UpdateTranscodeConfigRequest {
        enabled: (normalized == TranscodeAppId::Jellyfin.as_str()).then_some(enabled),
        apps: Some(apps),
        ..Default::default()
    }
}

pub fn build_toggle_worker_service_request(enabled: bool) -> UpdateTranscodeConfigRequest {
    UpdateTranscodeConfigRequest {
        worker_service_enabled: Some(enabled),
        ..Default::default()
    }
}

pub fn build_update_worker_request(
    link_id: &str,
    enabled: bool,
    weight_raw: &str,
    max_jobs_raw: &str,
) -> Result<UpdateTranscodeConfigRequest, &'static str> {
    let trimmed_id = link_id.trim();
    if trimmed_id.is_empty() {
        return Err("Cluster.transcodeValidationLinkIdRequired");
    }
    let weight = parse_worker_weight(weight_raw)?;
    let max_jobs = parse_worker_max_jobs(max_jobs_raw)?;
    Ok(UpdateTranscodeConfigRequest {
        workers: Some(vec![UpdateTranscodeWorkerRequest {
            link_id: trimmed_id.to_string(),
            enabled,
            weight,
            max_jobs,
        }]),
        ..Default::default()
    })
}

pub fn build_parity_test_request(
    link_id: &str,
) -> Result<UpdateTranscodeConfigRequest, &'static str> {
    let trimmed_id = link_id.trim();
    if trimmed_id.is_empty() {
        return Err("Cluster.transcodeValidationLinkIdRequired");
    }
    Ok(UpdateTranscodeConfigRequest {
        run_parity_test_link_id: Some(trimmed_id.to_string()),
        ..Default::default()
    })
}

pub fn effective_worker_supports_transcode(
    worker: &TranscodeWorkerView,
    live_peer: Option<&PeerLinkView>,
) -> bool {
    worker.compatibility != "incompatible"
        && worker.supports_transcode
        && live_peer.is_none_or(supports_transcode)
}

/// Returns `true` when the peer has granted a scope that authorizes Jellyfin package alignment
/// (`POST /api/v1/peers/{id}/admin/packages/jellyfin/update`): `updates: write` (narrowed to
/// Jellyfin updates on the peer) or `marketplace: write`.
pub fn has_peer_jellyfin_update_grant(
    worker: &TranscodeWorkerView,
    live_peer: Option<&PeerLinkView>,
) -> bool {
    worker.has_updates_write_grant
        || live_peer.is_some_and(|peer| {
            peer.grants
                .outbound
                .as_ref()
                .is_some_and(|grant| grant.access.marketplace.allows_write())
        })
}

pub fn resolve_align_action_for_peer(
    worker: &TranscodeWorkerView,
    live_peer: Option<&PeerLinkView>,
) -> AlignAction {
    if !worker.ffmpeg_mismatch {
        return AlignAction::None;
    }
    match worker.align_target.as_deref().map(str::trim) {
        Some("local") => AlignAction::UpdateLocal {
            path: peer_package_update_path(None),
        },
        Some("peer") => {
            if !has_peer_jellyfin_update_grant(worker, live_peer) {
                return AlignAction::DisabledMissingUpdatesGrant {
                    peer_name: worker.peer_name.clone(),
                    reason_key: "Cluster.transcodeAlignRequiresUpdatesGrant",
                };
            }
            if worker.link_state != "active" {
                return AlignAction::DisabledLinkUnavailable {
                    peer_name: worker.peer_name.clone(),
                    reason_key: "Cluster.transcodeAlignRequiresActiveLink",
                };
            }
            let trimmed_id = worker.link_id.trim();
            if trimmed_id.is_empty() {
                return AlignAction::None;
            }
            AlignAction::UpdatePeer {
                link_id: trimmed_id.to_string(),
                peer_name: worker.peer_name.clone(),
                path: peer_package_update_path(Some(trimmed_id)),
            }
        }
        _ => AlignAction::None,
    }
}

pub fn resolve_align_action(worker: &TranscodeWorkerView) -> AlignAction {
    resolve_align_action_for_peer(worker, None)
}

pub fn can_enable_worker(worker: &TranscodeWorkerView, live_peer: Option<&PeerLinkView>) -> bool {
    effective_worker_supports_transcode(worker, live_peer)
        && worker.has_transcode_write_grant
        && worker.link_state == "active"
}

pub fn can_save_worker(
    worker: &TranscodeWorkerView,
    draft_enabled: bool,
    live_peer: Option<&PeerLinkView>,
) -> bool {
    if draft_enabled {
        can_enable_worker(worker, live_peer)
    } else {
        worker.enabled || can_enable_worker(worker, live_peer)
    }
}

pub fn can_run_parity_test(worker: &TranscodeWorkerView, live_peer: Option<&PeerLinkView>) -> bool {
    effective_worker_supports_transcode(worker, live_peer)
        && worker.has_transcode_write_grant
        && worker.link_state == "active"
        && !worker.link_id.trim().is_empty()
}

pub fn worker_capability_reason(
    locale: &str,
    worker: &TranscodeWorkerView,
    live_peer: Option<&PeerLinkView>,
) -> Option<String> {
    if worker.compatibility == "incompatible"
        || live_peer.is_some_and(|peer| peer.compatibility == "incompatible")
    {
        return Some(translate_with(
            locale,
            "Cluster.compatIncompatibleHint",
            &[("peer", &worker.peer_name)],
        ));
    }
    if !effective_worker_supports_transcode(worker, live_peer) {
        return Some(translate_with(
            locale,
            "Cluster.transcodeUpdatePeerHint",
            &[("peer", &worker.peer_name)],
        ));
    }
    None
}

pub fn worker_control_disabled_reason(
    locale: &str,
    worker: &TranscodeWorkerView,
    live_peer: Option<&PeerLinkView>,
) -> Option<String> {
    if let Some(cap_reason) = worker_capability_reason(locale, worker, live_peer) {
        return Some(cap_reason);
    }
    if !worker.has_transcode_write_grant {
        return Some(translate_with(
            locale,
            "Cluster.transcodeMissingWriteGrant",
            &[("peer", &worker.peer_name)],
        ));
    }
    if worker.link_state != "active" {
        return Some(translate_with(
            locale,
            "Cluster.transcodeLinkNotActive",
            &[("peer", &worker.peer_name)],
        ));
    }
    None
}

pub fn worker_eligibility_presentation(
    worker: &TranscodeWorkerView,
) -> (&'static str, &'static str) {
    if !worker.enabled {
        ("Cluster.transcodeEligibilityDisabled", "muted")
    } else if worker.eligible {
        ("Cluster.transcodeEligibilityEligible", "success")
    } else if worker.ffmpeg_mismatch {
        ("Cluster.transcodeEligibilityVersionMismatch", "warning")
    } else if worker
        .unhealthy_until
        .as_deref()
        .is_some_and(|ts| !ts.trim().is_empty())
    {
        ("Cluster.transcodeEligibilityUnhealthy", "danger")
    } else {
        ("Cluster.transcodeEligibilityIneligible", "warning")
    }
}

pub fn worker_parity_presentation(worker: &TranscodeWorkerView) -> (&'static str, &'static str) {
    if worker.parity_ok {
        ("Cluster.transcodeParityPassed", "success")
    } else if worker
        .parity_error
        .as_deref()
        .is_some_and(|err| !err.trim().is_empty())
    {
        ("Cluster.transcodeParityFailed", "danger")
    } else {
        ("Cluster.transcodeParityUntested", "muted")
    }
}

pub fn format_ffmpeg_version(
    locale: &str,
    package_version: Option<&str>,
    ffmpeg_version: Option<&str>,
) -> String {
    let pkg = package_version.map(str::trim).filter(|s| !s.is_empty());
    let ff = ffmpeg_version.map(str::trim).filter(|s| !s.is_empty());
    match (pkg, ff) {
        (Some(p), Some(f)) if p == f => p.to_string(),
        (Some(p), Some(f)) => format!("{p} ({f})"),
        (Some(p), None) => p.to_string(),
        (None, Some(f)) => f.to_string(),
        (None, None) => translate(locale, "Not reported"),
    }
}

pub fn format_local_render_node(locale: &str, local: &LocalTranscodeInfoView) -> String {
    let primary = local
        .primary_render_node
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            local
                .render_nodes
                .first()
                .map(|node| node.path.trim())
                .filter(|s| !s.is_empty())
        });
    let Some(path) = primary else {
        return translate(locale, "Not reported");
    };
    let vendor = local
        .render_nodes
        .iter()
        .find(|node| node.path.trim() == path)
        .and_then(|node| node.vendor.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match vendor {
        Some(v) => format!("{path} ({v})"),
        None => path.to_string(),
    }
}

pub fn format_mismatch_banner(
    locale: &str,
    local: &LocalTranscodeInfoView,
    worker: &TranscodeWorkerView,
) -> Option<String> {
    if !worker.ffmpeg_mismatch {
        return None;
    }
    if let Some(msg) = worker
        .ffmpeg_mismatch_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(msg.to_string());
    }
    let local_name = if local.server_name.trim().is_empty() {
        translate(locale, "Cluster.transcodeLocalDefaultName")
    } else {
        local.server_name.trim().to_string()
    };
    let local_version = format_ffmpeg_version(
        locale,
        local.package_version.as_deref(),
        local.ffmpeg_version.as_deref(),
    );
    let peer_version = format_ffmpeg_version(
        locale,
        worker.package_version.as_deref(),
        worker.ffmpeg_version.as_deref(),
    );
    Some(translate_with(
        locale,
        "Cluster.transcodeVersionMismatchFallback",
        &[
            ("local_name", &local_name),
            ("local_version", &local_version),
            ("peer_name", &worker.peer_name),
            ("peer_version", &peer_version),
        ],
    ))
}

pub fn format_parity_result_banner(
    locale: &str,
    peer_name: &str,
    result: &ParityTestResultView,
) -> String {
    let ms = result.elapsed_ms.to_string();
    if result.ok {
        translate_with(
            locale,
            "Cluster.transcodeParityResultPassed",
            &[("peer", peer_name), ("ms", &ms)],
        )
    } else if let Some(err) = result
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        translate_with(
            locale,
            "Cluster.transcodeParityResultFailed",
            &[("peer", peer_name), ("ms", &ms), ("error", err)],
        )
    } else {
        translate_with(
            locale,
            "Cluster.transcodeParityResultFailedNoDetail",
            &[("peer", peer_name), ("ms", &ms)],
        )
    }
}

pub fn format_job_target(locale: &str, job: &TranscodeJobView) -> String {
    if job.ran_locally {
        return translate(locale, "Cluster.transcodeJobTargetLocal");
    }
    let peer = job
        .peer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            job.link_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    match peer {
        Some(name) => translate_with(
            locale,
            "Cluster.transcodeJobTargetRemote",
            &[("peer", name)],
        ),
        None => translate(locale, "Cluster.transcodeJobTargetRemoteUnknown"),
    }
}

pub fn format_job_duration(locale: &str, started_at: &str, ended_at: Option<&str>) -> String {
    let Some(end_raw) = ended_at.map(str::trim).filter(|s| !s.is_empty()) else {
        return "—".to_string();
    };
    let (Some(start_ms), Some(end_ms)) = (
        parse_utc_timestamp_str_ms(started_at),
        parse_utc_timestamp_str_ms(end_raw),
    ) else {
        return translate(locale, "Not reported");
    };
    if !start_ms.is_finite() || !end_ms.is_finite() || end_ms < start_ms {
        return translate(locale, "Not reported");
    }
    let delta_ms = (end_ms - start_ms).round() as u64;
    if delta_ms < 1_000 {
        format!("{delta_ms} ms")
    } else {
        format_duration_span(delta_ms / 1_000, locale)
    }
}

pub fn job_exit_presentation(
    locale: &str,
    exit_code: Option<i32>,
    ended_at: Option<&str>,
) -> (String, &'static str) {
    match exit_code {
        Some(0) => (translate(locale, "Cluster.transcodeJobExitOk"), "success"),
        Some(code) => (
            translate_with(
                locale,
                "Cluster.transcodeJobExitFailed",
                &[("code", &code.to_string())],
            ),
            "danger",
        ),
        None => {
            if ended_at.map(str::trim).is_none_or(str::is_empty) {
                (translate(locale, "Cluster.transcodeJobRunning"), "success")
            } else {
                (
                    translate(locale, "Cluster.transcodeJobExitUnknown"),
                    "muted",
                )
            }
        }
    }
}

fn dom_safe_id(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum TranscodeAction {
    #[default]
    Idle,
    ToggleApp(String),
    ToggleWorkerService,
    SaveDispatchPolicy,
    SaveWorker(String),
    RunParity(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PutSaveTarget {
    None,
    DispatchPolicy,
    Worker(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StatusNotice {
    AlignQueuedLocal,
    AlignQueuedPeer(String),
}

#[cfg(target_arch = "wasm32")]
fn try_focus_element_id(id: &str) -> bool {
    use wasm_bindgen::JsCast;
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return false;
    };
    let Some(el) = document.get_element_by_id(id) else {
        return false;
    };
    let Ok(html_el) = el.dyn_into::<web_sys::HtmlElement>() else {
        return false;
    };
    if !html_el.is_connected() || html_el.matches(":disabled").unwrap_or(false) {
        return false;
    }
    let _ = html_el.focus();
    document.active_element().as_ref() == Some(html_el.unchecked_ref())
}

#[cfg(target_arch = "wasm32")]
fn schedule_focus_ids(
    timer_slot: StoredValue<Option<gloo_timers::callback::Timeout>, LocalStorage>,
    session_epoch: RwSignal<u64>,
    expected_epoch: u64,
    candidates: Vec<String>,
) {
    timer_slot.set_value(None);
    if candidates.iter().any(|id| try_focus_element_id(id)) {
        return;
    }
    let origin = focused_element();
    let timer = gloo_timers::callback::Timeout::new(0, move || {
        // The user may have moved on since the first attempt.
        if session_epoch.try_get_untracked() != Some(expected_epoch)
            || !save_may_move_focus(origin.as_ref())
        {
            return;
        }
        let _ = candidates.iter().any(|id| try_focus_element_id(id));
    });
    timer_slot.set_value(Some(timer));
}

#[cfg(not(target_arch = "wasm32"))]
fn schedule_focus_ids(
    timer_slot: StoredValue<Option<gloo_timers::callback::Timeout>, LocalStorage>,
    session_epoch: RwSignal<u64>,
    expected_epoch: u64,
    candidates: Vec<String>,
) {
    let _ = (timer_slot, session_epoch, expected_epoch, candidates);
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalAlignRowData {
    server_name: String,
    package_version: Option<String>,
    ffmpeg_version: Option<String>,
    package_name: Option<String>,
    render_nodes: Vec<TranscodeRenderNodeView>,
    primary_render_node: Option<String>,
    encoders: Vec<String>,
    local_needs_update: bool,
    any_mismatch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkerAlignRowData {
    peer_name: String,
    link_state: String,
    package_version: Option<String>,
    ffmpeg_version: Option<String>,
    render_node: Option<String>,
    encoders: Vec<String>,
    ffmpeg_mismatch: bool,
    align_action: AlignAction,
}

/// Splits `"value (detail)"` before the parenthesis so a narrow table cell can only wrap there,
/// never inside the version or device path.
fn split_parenthetical(value: &str) -> (String, Option<String>) {
    match value.find(" (") {
        Some(index) => (
            value[..index].to_string(),
            Some(value[index + 1..].to_string()),
        ),
        None => (value.to_string(), None),
    }
}

fn parenthetical_cell(value: &str) -> impl IntoView {
    let (head, tail) = split_parenthetical(value);
    view! {
        <span class="af-cluster-nowrap">{head}</span>
        {tail.map(|tail| view! { " " <span class="af-cluster-nowrap">{tail}</span> })}
    }
}

fn active_jobs_meter_pct(active: u32, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    active.min(max).saturating_mul(100) / max
}

#[component]
pub fn RemoteTranscodeLocalOnly() -> impl IntoView {
    let context = app();
    view! {
        <div
            data-testid="cluster-transcode-local-only"
            class="af-v2-callout"
            data-tone="warn"
        >
            <Icon name=IconName::TriangleAlert />
            <div class="min-w-0">
                <h3 class="af-v2-callout-title">
                    {move || tt(context, "Cluster.transcodeHeading")}
                </h3>
                <p class="af-v2-callout-body">
                    {move || {
                        let server = context.active_server_name().unwrap_or_default();
                        tt_with(
                            context,
                            "PeerSwitch.clusterTranscodeLocalOnly",
                            &[("server", &server)],
                        )
                    }}
                </p>
            </div>
            <div class="af-v2-callout-actions">
                <button
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-tone="warn"
                    on:click=move |_| context.exit_to_local_server()
                >
                    {move || tt(context, "PeerSwitch.exitToThisServer")}
                </button>
            </div>
        </div>
    }
}

/// This server's distributed Jellyfin transcoding controls. Mounted only while no peer is
/// selected; see [`RemoteTranscodeLocalOnly`].
#[component]
pub fn TranscodeSection(
    peers: Signal<Vec<PeerLinkView>>,
    parent_revision: RwSignal<u64>,
    on_refresh_peers: Callback<()>,
    #[prop(optional)] strip_summary: Option<RwSignal<Option<TranscodeStripSummary>>>,
    #[prop(optional)] hide_refresh: bool,
) -> impl IntoView {
    let context = app();
    let state = RwSignal::new(TranscodeSectionState::default());
    let loading = RwSignal::new(true);
    let load_error = RwSignal::new(None::<PeerApiError>);
    let mutation_error = RwSignal::new(None::<PeerApiError>);
    let status_notice = RwSignal::new(None::<StatusNotice>);
    let local_revision = RwSignal::new(0u64);
    let load_generation = RwSignal::new(0u64);
    let mutation_generation = RwSignal::new(0u64);
    let busy_action = RwSignal::new(TranscodeAction::Idle);
    let align_busy = RwSignal::new(BTreeSet::<String>::new());
    let reads = owned_resource_reads();
    let last_epoch = StoredValue::new(context.session_epoch.get_untracked());
    let focus_timer = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    let last_policy_focus_id = StoredValue::new(String::from("cluster-transcode-dispatch-policy"));

    on_cleanup(move || {
        focus_timer.set_value(None);
        let _ = mutation_generation.try_update(|g| *g = g.wrapping_add(1));
        let _ = load_generation.try_update(|g| *g = g.wrapping_add(1));
        if let Some(sig) = strip_summary {
            let _ = sig.try_set(None);
        }
        reads.with_value(ResourceReads::cancel);
    });

    let trigger_local_refresh = Callback::new(move |()| {
        local_revision.update(|rev| *rev = rev.wrapping_add(1));
    });

    // Fenced GET /api/v1/admin/peers/transcode on mount, parent poll ticks, session switches,
    // and explicit refresh actions.
    Effect::new(move |_| {
        let epoch = context.session_epoch.get();
        if last_epoch.get_value() != epoch {
            focus_timer.set_value(None);
            state.update(TranscodeSectionState::reset);
            load_error.set(None);
            mutation_error.set(None);
            status_notice.set(None);
            busy_action.set(TranscodeAction::Idle);
            align_busy.update(BTreeSet::clear);
            mutation_generation.update(|g| *g = g.wrapping_add(1));
            last_epoch.set_value(epoch);
        }
        let _parent_rev = parent_revision.get();
        let _local_rev = local_revision.get();
        if !context.is_admin() {
            reads.with_value(ResourceReads::cancel);
            loading.set(false);
            return;
        }
        load_generation.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = load_generation.get_untracked();
        loading.set(true);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let work = async move {
                if load_generation.try_get_untracked() != Some(ticket)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                {
                    return None;
                }
                Some(
                    peer_api_request::<TranscodeConfigResponse>(PEER_TRANSCODE_PATH, "GET", None)
                        .await,
                )
            };
            let Some(Some(result)) = run_resource_read(job, work).await else {
                return;
            };
            if load_generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(epoch)
            {
                return;
            }
            match result {
                Ok(data) => {
                    state.update(|s| s.apply_loaded(data));
                    load_error.set(None);
                }
                Err(error) => {
                    load_error.set(Some(error));
                }
            }
            loading.set(false);
        });
    });

    let config_memo = Memo::new(move |_| state.with(|s| s.config.clone()));

    Effect::new(move |_| {
        let Some(sig) = strip_summary else {
            return;
        };
        let next = config_memo.with(|cfg| cfg.as_ref().map(compute_strip_summary));
        if sig.get_untracked() != next {
            sig.set(next);
        }
    });
    // Name the server the worker toggle applies to so it can't be mistaken for a selected
    // peer's setting (issue #12).
    let worker_service_label = move || {
        let name = config_memo.with(|c| {
            c.as_ref()
                .map(|cfg| cfg.local.server_name.trim().to_string())
                .unwrap_or_default()
        });
        if name.is_empty() {
            tt(context, "Cluster.transcodeWorkerServiceLabel")
        } else {
            tt_with(
                context,
                "Cluster.transcodeWorkerServiceLabelNamed",
                &[("server", &name)],
            )
        }
    };
    let is_mutating = Signal::derive(move || busy_action.get() != TranscodeAction::Idle);

    // Submits a targeted PUT /api/v1/admin/peers/transcode fenced by session epoch and
    // mutation generation, cancelling any stale in-flight GET before applying the result.
    let submit_put =
        move |action: TranscodeAction,
              req: UpdateTranscodeConfigRequest,
              save_target: PutSaveTarget,
              on_success: Callback<(TranscodeConfigResponse, bool)>| {
            if busy_action.get_untracked() != TranscodeAction::Idle || !context.is_admin_untracked()
            {
                return;
            }
            let body = match serde_json::to_value(&req) {
                Ok(val) => val,
                Err(err) => {
                    mutation_error.set(Some(PeerApiError::client(err.to_string())));
                    return;
                }
            };
            let epoch = context.session_epoch.get_untracked();
            let ticket = mutation_generation.get_untracked();
            // Read before the control is disabled and the request is awaited.
            let origin = focused_element();
            mutation_error.set(None);
            busy_action.set(action);
            let mut guard =
                ValueBusyGuard::for_generation(busy_action, mutation_generation, ticket);
            spawn_local(async move {
                let result = peer_api_request::<TranscodeConfigResponse>(
                    PEER_TRANSCODE_PATH,
                    "PUT",
                    Some(&body),
                )
                .await;
                if mutation_generation.try_get_untracked() != Some(ticket)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                    || !context.is_admin_untracked()
                {
                    return;
                }
                guard.release();
                match result {
                    Ok(updated) => {
                        // Cancel any older GET so it cannot overwrite this newer PUT response.
                        load_generation.update(|g| *g = g.wrapping_add(1));
                        reads.with_value(ResourceReads::cancel);
                        loading.set(false);
                        load_error.set(None);
                        mutation_error.set(None);
                        let response_for_cb = updated.clone();
                        // Decided before the state update unmounts the Save button.
                        let may_move_focus = save_may_move_focus(origin.as_ref());
                        state.update(|s| match save_target {
                            PutSaveTarget::Worker(ref link_id) => {
                                s.apply_worker_saved(link_id, updated);
                            }
                            PutSaveTarget::DispatchPolicy => {
                                s.apply_policy_saved(updated);
                            }
                            PutSaveTarget::None => {
                                s.apply_loaded(updated);
                            }
                        });
                        on_success.run((response_for_cb, may_move_focus));
                    }
                    Err(api_err) => {
                        mutation_error.set(Some(api_err));
                    }
                }
            });
        };

    let submit_align_update = Callback::new(move |action: AlignAction| {
        if !context.is_admin_untracked() {
            return;
        }
        let (target_key, path, peer_label) = match action {
            AlignAction::UpdateLocal { path } => ("local".to_string(), path, None),
            AlignAction::UpdatePeer {
                link_id,
                peer_name,
                path,
            } => (format!("peer:{link_id}"), path, Some(peer_name)),
            AlignAction::None
            | AlignAction::DisabledMissingUpdatesGrant { .. }
            | AlignAction::DisabledLinkUnavailable { .. } => return,
        };
        if align_busy.with_untracked(|set| set.contains(&target_key)) {
            return;
        }
        let epoch = context.session_epoch.get_untracked();
        let ticket = mutation_generation.get_untracked();
        mutation_error.set(None);
        align_busy.update(|set| {
            set.insert(target_key.clone());
        });
        let mut guard = SetBusyGuard::for_generation(
            align_busy,
            target_key.clone(),
            mutation_generation,
            ticket,
        );
        spawn_local(async move {
            let result = if peer_label.is_some() {
                peer_api_request::<Value>(&path, "POST", None).await
            } else {
                // Strictly local same-origin POST with CSRF even when a remote peer is selected.
                local_same_origin_post::<Value>(&path, None).await
            };
            if mutation_generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || !context.is_admin_untracked()
            {
                return;
            }
            guard.release();
            match result {
                Ok(_) => {
                    mutation_error.set(None);
                    match peer_label {
                        Some(peer_name) => {
                            status_notice
                                .set(Some(StatusNotice::AlignQueuedPeer(peer_name.clone())));
                            context.toast_with(
                                "Cluster.transcodeAlignQueuedPeerToast",
                                &[("peer", &peer_name)],
                                false,
                            );
                        }
                        None => {
                            status_notice.set(Some(StatusNotice::AlignQueuedLocal));
                            context.toast("Cluster.transcodeAlignQueuedLocalToast", false);
                        }
                    }
                    trigger_local_refresh.run(());
                    on_refresh_peers.run(());
                }
                Err(api_err) => {
                    mutation_error.set(Some(api_err));
                }
            }
        });
    });

    let on_toggle_app = Callback::new(
        move |(app_id, display_name, next): (String, String, bool)| {
            let backend_supports_apps =
                config_memo.with_untracked(|cfg| cfg.as_ref().is_some_and(|c| !c.apps.is_empty()));
            let app_id_for_cb = app_id.clone();
            let display_for_cb = display_name.clone();
            submit_put(
                TranscodeAction::ToggleApp(app_id.clone()),
                build_toggle_app_request(&app_id, next, backend_supports_apps),
                PutSaveTarget::None,
                Callback::new(move |(updated, _): (TranscodeConfigResponse, bool)| {
                    let effective_enabled = effective_transcode_apps(&updated)
                        .into_iter()
                        .find(|entry| entry.app.eq_ignore_ascii_case(&app_id_for_cb))
                        .map(|entry| entry.enabled)
                        .unwrap_or(next);
                    let key = if effective_enabled {
                        "Cluster.transcodeAppEnabledToast"
                    } else {
                        "Cluster.transcodeAppDisabledToast"
                    };
                    context.toast_with(key, &[("app", &display_for_cb)], false);
                }),
            );
        },
    );

    let toggle_worker_service = move |_| {
        let current = config_memo
            .with_untracked(|cfg| cfg.as_ref().is_some_and(|c| c.worker_service_enabled));
        let next = !current;
        submit_put(
            TranscodeAction::ToggleWorkerService,
            build_toggle_worker_service_request(next),
            PutSaveTarget::None,
            Callback::new(move |(updated, _): (TranscodeConfigResponse, bool)| {
                let key = if updated.worker_service_enabled {
                    "Cluster.transcodeWorkerServiceEnabledToast"
                } else {
                    "Cluster.transcodeWorkerServiceDisabledToast"
                };
                context.toast(key, false);
            }),
        );
    };

    let dispatch_draft = Memo::new(move |_| state.with(|s| s.dispatch_draft.clone()));
    let is_dispatch_dirty = Memo::new(move |_| state.with(|s| s.is_dispatch_dirty()));

    let on_save_dispatch_policy = move |_| {
        let draft = state.with_untracked(|s| s.dispatch_draft.clone());
        let req = match build_update_dispatch_policy_request(
            &draft.dispatch_policy,
            &draft.local_max_jobs_input,
            &draft.local_max_cpu_jobs_input,
        ) {
            Ok(req) => req,
            Err(key) => {
                mutation_error.set(Some(PeerApiError::client(tt(context, key))));
                return;
            }
        };
        let expected_epoch = context.session_epoch.get_untracked();
        submit_put(
            TranscodeAction::SaveDispatchPolicy,
            req,
            PutSaveTarget::DispatchPolicy,
            Callback::new(
                move |(_, may_move_focus): (TranscodeConfigResponse, bool)| {
                    context.toast("Cluster.transcodeDispatchPolicySavedToast", false);
                    if !may_move_focus {
                        return;
                    }
                    let edited = last_policy_focus_id.get_value();
                    schedule_focus_ids(
                        focus_timer,
                        context.session_epoch,
                        expected_epoch,
                        vec![
                            edited,
                            "cluster-transcode-dispatch-policy".to_string(),
                            "cluster-transcode-dispatch-policy-status".to_string(),
                        ],
                    );
                },
            ),
        );
    };

    let on_save_worker = Callback::new(
        move |(link_id, peer_name, focus_candidates): (String, String, Vec<String>)| {
            let draft = state.with_untracked(|s| {
                s.config
                    .as_ref()
                    .and_then(|cfg| cfg.workers.iter().find(|w| w.link_id == link_id))
                    .map(|worker| s.draft_for(worker))
            });
            let Some(draft) = draft else {
                return;
            };
            let req = match build_update_worker_request(
                &link_id,
                draft.enabled,
                &draft.weight_input,
                &draft.max_jobs_input,
            ) {
                Ok(req) => req,
                Err(key) => {
                    mutation_error.set(Some(PeerApiError::client(tt(context, key))));
                    return;
                }
            };
            let peer_for_toast = peer_name.clone();
            let expected_epoch = context.session_epoch.get_untracked();
            submit_put(
                TranscodeAction::SaveWorker(link_id.clone()),
                req,
                PutSaveTarget::Worker(link_id),
                Callback::new(
                    move |(_, may_move_focus): (TranscodeConfigResponse, bool)| {
                        context.toast_with(
                            "Cluster.transcodeWorkerSavedToast",
                            &[("peer", &peer_for_toast)],
                            false,
                        );
                        if may_move_focus {
                            schedule_focus_ids(
                                focus_timer,
                                context.session_epoch,
                                expected_epoch,
                                focus_candidates.clone(),
                            );
                        }
                    },
                ),
            );
        },
    );

    let on_run_parity = Callback::new(move |(link_id, peer_name): (String, String)| {
        let req = match build_parity_test_request(&link_id) {
            Ok(req) => req,
            Err(key) => {
                mutation_error.set(Some(PeerApiError::client(tt(context, key))));
                return;
            }
        };
        let peer_for_toast = peer_name.clone();
        let link_for_check = link_id.clone();
        submit_put(
            TranscodeAction::RunParity(link_id),
            req,
            PutSaveTarget::None,
            Callback::new(move |(updated, _): (TranscodeConfigResponse, bool)| {
                if let Some(parity) = updated.parity_result.as_ref() {
                    let ms = parity.elapsed_ms.to_string();
                    if parity.ok {
                        context.toast_with(
                            "Cluster.transcodeParityPassedToast",
                            &[("peer", &peer_for_toast), ("ms", &ms)],
                            false,
                        );
                    } else {
                        context.toast_with(
                            "Cluster.transcodeParityFailedToast",
                            &[("peer", &peer_for_toast)],
                            true,
                        );
                    }
                } else if let Some(worker) =
                    updated.workers.iter().find(|w| w.link_id == link_for_check)
                {
                    if worker.parity_ok {
                        context.toast_with(
                            "Cluster.transcodeParityPassedToast",
                            &[("peer", &peer_for_toast), ("ms", "0")],
                            false,
                        );
                    } else {
                        context.toast_with(
                            "Cluster.transcodeParityFailedToast",
                            &[("peer", &peer_for_toast)],
                            true,
                        );
                    }
                }
            }),
        );
    });

    let has_config = Memo::new(move |_| state.with(|s| s.config.is_some()));

    let app_ids = Memo::new(move |_| {
        state.with(|s| {
            s.config
                .as_ref()
                .map(|c| {
                    effective_transcode_apps(c)
                        .into_iter()
                        .map(|a| a.app)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });

    let worker_ids = Memo::new(move |_| {
        state.with(|s| {
            s.config
                .as_ref()
                .map(|c| {
                    c.workers
                        .iter()
                        .map(|w| w.link_id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });

    let mismatch_banners = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        state.with(|s| {
            s.config
                .as_ref()
                .map(|cfg| {
                    cfg.workers
                        .iter()
                        .filter_map(|w| {
                            format_mismatch_banner(&locale, &cfg.local, w)
                                .map(|msg| (w.link_id.clone(), msg))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });

    let local_align_data = Memo::new(move |_| {
        state.with(|s| {
            s.config.as_ref().map(|cfg| LocalAlignRowData {
                server_name: cfg.local.server_name.clone(),
                package_version: cfg.local.package_version.clone(),
                ffmpeg_version: cfg.local.ffmpeg_version.clone(),
                package_name: cfg
                    .local
                    .package_name
                    .clone()
                    .filter(|name| !name.trim().is_empty()),
                render_nodes: cfg.local.render_nodes.clone(),
                primary_render_node: cfg.local.primary_render_node.clone(),
                encoders: cfg.local.encoders.clone(),
                local_needs_update: cfg
                    .workers
                    .iter()
                    .any(|w| matches!(resolve_align_action(w), AlignAction::UpdateLocal { .. })),
                any_mismatch: cfg.workers.iter().any(|w| w.ffmpeg_mismatch),
            })
        })
    });

    let job_ids = Memo::new(move |_| {
        state.with(|s| {
            s.config
                .as_ref()
                .map(|c| {
                    c.recent_jobs
                        .iter()
                        .map(|j| j.id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let has_jobs = Memo::new(move |_| !job_ids.with(Vec::is_empty));

    view! {
        <div data-testid="cluster-transcode-section" class="af-cluster-tc">
            <section class="af-v2-section">
                <div class="af-v2-section-head">
                    <div class="af-cluster-sec-title">
                        <h3>{move || tt(context, "Cluster.transcodeHeading")}</h3>
                        <p class="af-v2-section-desc">
                            {move || tt(context, "Cluster.transcodeDescription")}
                        </p>
                    </div>
                    {(!hide_refresh).then(|| {
                        view! {
                            <div class="af-v2-section-actions">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-variant="ghost"
                                    disabled=move || loading.get() || is_mutating.get()
                                    aria-label=move || tt(context, "Cluster.transcodeRefreshAction")
                                    on:click=move |_| trigger_local_refresh.run(())
                                >
                                    <Icon name=IconName::RefreshCw />
                                    <span>{move || tt(context, "Common.refresh")}</span>
                                </button>
                            </div>
                        }
                    })}
                </div>

                <Show when=move || loading.get() && config_memo.with(Option::is_none)>
                    <p role="status" class="af-cluster-inline-loading">
                        {move || tt(context, "Common.loading")}
                    </p>
                </Show>

                <Show when=move || load_error.get().is_some()>
                    <div class="af-cluster-stack-sm">
                        <PeerErrorAlert error=load_error />
                        <div>
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                on:click=move |_| trigger_local_refresh.run(())
                            >
                                {move || tt(context, "Common.retry")}
                            </button>
                        </div>
                    </div>
                </Show>

                <PeerErrorAlert
                    error=mutation_error
                    on_dismiss=Callback::new(move |()| mutation_error.set(None))
                />

                <Show when=move || status_notice.get().is_some()>
                    {move || {
                        status_notice.get().map(|notice| {
                            let message = match notice {
                                StatusNotice::AlignQueuedLocal => {
                                    tt(context, "Cluster.transcodeAlignQueuedLocalStatus")
                                }
                                StatusNotice::AlignQueuedPeer(peer_name) => tt_with(
                                    context,
                                    "Cluster.transcodeAlignQueuedPeerStatus",
                                    &[("peer", &peer_name)],
                                ),
                            };
                            view! {
                                <div
                                    role="status"
                                    data-testid="transcode-status-notice"
                                    class="af-v2-callout"
                                    data-tone="ok"
                                >
                                    <Icon name=IconName::Check />
                                    <p class="af-v2-callout-body">{message}</p>
                                    <div class="af-v2-callout-actions">
                                        <button
                                            type="button"
                                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                                            aria-label=move || tt(context, "Cluster.dismissError")
                                            on:click=move |_| status_notice.set(None)
                                        >
                                            <Icon name=IconName::X />
                                        </button>
                                    </div>
                                </div>
                            }
                        })
                    }}
                </Show>

                <Show when=move || has_config.get()>
                    // 1. Per-app offload toggles/status + local worker service controls + runtime health
                    <div class="af-cluster-stack">
                        <div data-testid="transcode-apps-list" class="af-v2-panel">
                            <For
                                each=move || app_ids.get()
                                key=|id| id.clone()
                                children=move |app_id| {
                                    view! {
                                        <TranscodeAppCard
                                            app_id=app_id
                                            state=state
                                            busy_action=busy_action
                                            on_toggle=on_toggle_app
                                        />
                                    }
                                }
                            />
                        </div>

                        <div class="af-v2-panel af-v2-rows">
                            <div class="af-v2-row af-cluster-toggle-row">
                                <div class="af-cluster-row-copy">
                                    <div class="af-v2-row-title">
                                        {worker_service_label}
                                    </div>
                                    <p class="af-v2-row-desc">
                                        {move || tt(context, "Cluster.transcodeWorkerServiceHint")}
                                    </p>
                                </div>
                                <div class="af-cluster-row-ctl">
                                    <Show when=move || busy_action.get() == TranscodeAction::ToggleWorkerService>
                                        <span class="af-cluster-busy-note">
                                            {move || tt(context, "Cluster.transcodeSwitchUpdating")}
                                        </span>
                                    </Show>
                                    <input
                                        type="checkbox"
                                        role="switch"
                                        data-testid="transcode-worker-service-toggle"
                                        class="af-v2-switch"
                                        aria-checked=move || {
                                            if config_memo.with(|c| c.as_ref().is_some_and(|cfg| cfg.worker_service_enabled)) {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        aria-label=worker_service_label
                                        disabled=move || is_mutating.get()
                                        prop:checked=move || {
                                            let _ = busy_action.get();
                                            config_memo.with(|c| c.as_ref().is_some_and(|cfg| cfg.worker_service_enabled))
                                        }
                                        on:change=toggle_worker_service
                                    />
                                </div>
                            </div>

                            <form
                                data-testid="transcode-dispatch-policy-panel"
                                class="af-v2-row af-cluster-policy-row"
                                on:submit=move |event| {
                                    event.prevent_default();
                                    on_save_dispatch_policy(());
                                }
                            >
                                <div class="af-cluster-row-copy">
                                    <div class="af-cluster-title-line">
                                        <span class="af-v2-row-title">
                                            {move || tt(context, "Cluster.transcodeDispatchPolicyHeading")}
                                        </span>
                                        <Show when=move || is_dispatch_dirty.get()>
                                            <span class="af-v2-chip af-cluster-chip-inline" data-tone="warn">
                                                {move || tt(context, "Common.unsavedChanges")}
                                            </span>
                                        </Show>
                                        {move || {
                                            let cfg = config_memo.get()?;
                                            let selected = dispatch_draft.get().dispatch_policy;
                                            matches!(selected.as_str(), "local_first" | "balanced").then(|| {
                                                let locale = crate::tabs::l10n::locale(context);
                                                let badge_text = local_active_jobs_tag(&locale, &cfg);
                                                view! {
                                                    <span
                                                        data-testid="transcode-local-active-jobs-badge"
                                                        class="af-v2-chip af-cluster-chip-inline af-v2-mono"
                                                    >
                                                        {badge_text}
                                                    </span>
                                                }
                                            })
                                        }}
                                    </div>
                                    <p class="af-v2-row-desc">
                                        {move || tt(context, "Cluster.transcodeDispatchPolicyShortHint")}
                                    </p>
                                </div>

                                <div class="af-cluster-policy-ctl">
                                    <div class="af-v2-field af-cluster-policy-select-field">
                                        <label for="cluster-transcode-dispatch-policy" class="sr-only">
                                            {move || tt(context, "Cluster.transcodeDispatchPolicyLabel")}
                                        </label>
                                        <select
                                            id="cluster-transcode-dispatch-policy"
                                            data-testid="transcode-dispatch-policy-select"
                                            class="af-v2-select"
                                            disabled=move || is_mutating.get()
                                            prop:value=move || dispatch_draft.get().dispatch_policy
                                            on:change=move |event| {
                                                let value = event_target_value(&event);
                                                last_policy_focus_id.set_value(
                                                    "cluster-transcode-dispatch-policy".to_string(),
                                                );
                                                state.update(|s| {
                                                    s.update_dispatch_draft(|d| {
                                                        d.dispatch_policy = value;
                                                    });
                                                });
                                            }
                                        >
                                            <option value="remote_first">
                                                {move || tt(context, "Cluster.transcodeDispatchPolicyRemoteFirst")}
                                            </option>
                                            <option value="local_first">
                                                {move || tt(context, "Cluster.transcodeDispatchPolicyLocalFirst")}
                                            </option>
                                            <option value="balanced">
                                                {move || tt(context, "Cluster.transcodeDispatchPolicyBalanced")}
                                            </option>
                                        </select>
                                    </div>

                                    <div class="af-v2-field af-cluster-num-field">
                                        <label for="cluster-transcode-local-max-jobs">
                                            {move || tt(context, "Cluster.transcodeLocalGpuJobsShortLabel")}
                                        </label>
                                        <span id="cluster-transcode-local-max-jobs-desc" class="sr-only">
                                            {move || tt(context, "Cluster.transcodeLocalMaxJobsLabel")}
                                        </span>
                                        <input
                                            id="cluster-transcode-local-max-jobs"
                                            data-testid="transcode-local-max-jobs-input"
                                            type="number"
                                            min=LOCAL_MAX_JOBS_MIN.to_string()
                                            max=LOCAL_MAX_JOBS_MAX.to_string()
                                            inputmode="numeric"
                                            aria-describedby="cluster-transcode-local-max-jobs-desc"
                                            title=move || tt(context, "Cluster.transcodeLocalMaxJobsLabel")
                                            class="af-v2-input af-cluster-num-input"
                                            disabled=move || is_mutating.get()
                                            prop:value=move || dispatch_draft.get().local_max_jobs_input
                                            on:input=move |event| {
                                                let value = event_target_value(&event);
                                                last_policy_focus_id.set_value(
                                                    "cluster-transcode-local-max-jobs".to_string(),
                                                );
                                                state.update(|s| {
                                                    s.update_dispatch_draft(|d| {
                                                        d.local_max_jobs_input = value;
                                                    });
                                                });
                                            }
                                        />
                                    </div>

                                    <div class="af-v2-field af-cluster-num-field">
                                        <label for="cluster-transcode-local-max-cpu-jobs">
                                            {move || tt(context, "Cluster.transcodeLocalCpuJobsShortLabel")}
                                        </label>
                                        <span id="cluster-transcode-local-max-cpu-jobs-desc" class="sr-only">
                                            {move || tt(context, "Cluster.transcodeLocalMaxCpuJobsLabel")}
                                        </span>
                                        <input
                                            id="cluster-transcode-local-max-cpu-jobs"
                                            data-testid="transcode-local-max-cpu-jobs-input"
                                            type="number"
                                            min=LOCAL_MAX_JOBS_MIN.to_string()
                                            max=LOCAL_MAX_JOBS_MAX.to_string()
                                            inputmode="numeric"
                                            aria-describedby="cluster-transcode-local-max-cpu-jobs-desc"
                                            title=move || tt(context, "Cluster.transcodeLocalMaxCpuJobsLabel")
                                            class="af-v2-input af-cluster-num-input"
                                            disabled=move || is_mutating.get()
                                            prop:value=move || dispatch_draft.get().local_max_cpu_jobs_input
                                            on:input=move |event| {
                                                let value = event_target_value(&event);
                                                last_policy_focus_id.set_value(
                                                    "cluster-transcode-local-max-cpu-jobs".to_string(),
                                                );
                                                state.update(|s| {
                                                    s.update_dispatch_draft(|d| {
                                                        d.local_max_cpu_jobs_input = value;
                                                    });
                                                });
                                            }
                                        />
                                    </div>

                                    <Show
                                        when=move || {
                                            is_dispatch_dirty.get()
                                                || busy_action.get() == TranscodeAction::SaveDispatchPolicy
                                        }
                                        fallback=move || {
                                            view! {
                                                <span
                                                    id="cluster-transcode-dispatch-policy-status"
                                                    role="status"
                                                    tabindex="-1"
                                                    data-testid="transcode-dispatch-policy-status"
                                                    class="af-cluster-clean-status"
                                                >
                                                    {move || tt(context, "Common.upToDate")}
                                                </span>
                                            }
                                        }
                                    >
                                        <button
                                            type="submit"
                                            data-testid="transcode-dispatch-policy-save"
                                            class="af-v2-btn af-v2-btn--sm af-cluster-policy-save"
                                            disabled=move || is_mutating.get()
                                        >
                                            {move || {
                                                if busy_action.get() == TranscodeAction::SaveDispatchPolicy {
                                                    tt(context, "Cluster.transcodeDispatchPolicySaving")
                                                } else {
                                                    tt(context, "Cluster.transcodeDispatchPolicySaveAction")
                                                }
                                            }}
                                        </button>
                                    </Show>
                                </div>
                            </form>

                            {move || {
                                let cfg = config_memo.get()?;
                                let locale = crate::tabs::l10n::locale(context);
                                let dispatcher_badge = if cfg.dispatcher_active {
                                    ("Cluster.transcodeStatusDispatcherActive", "ok")
                                } else {
                                    ("Cluster.transcodeStatusDispatcherInactive", "idle")
                                };
                                let shim_badge = if cfg.shim_installed {
                                    ("Cluster.transcodeStatusShimInstalled", "ok")
                                } else {
                                    ("Cluster.transcodeStatusShimMissing", "idle")
                                };
                                let worker_badge = if cfg.worker_service_active {
                                    ("Cluster.transcodeStatusWorkerActive", "ok")
                                } else if cfg.worker_service_enabled {
                                    ("Cluster.transcodeStatusWorkerEnabledStopped", "warn")
                                } else {
                                    ("Cluster.transcodeStatusWorkerDisabled", "idle")
                                };
                                let local_hw_verified = cfg.local.hw_encoders_verified;
                                let local_adapt_badge =
                                    adapt_backend_badge_key(cfg.local.adapt_backend_mode.as_deref());
                                let local_vulkan_compute = cfg.local.vulkan_compute == Some(true);
                                let local_vulkan_compute_title =
                                    format_vulkan_compute_tooltip(cfg.local.vulkan_device.as_deref());
                                let local_vulkan_video = cfg.local.vulkan_video == Some(true);
                                let local_vulkan_video_title = format_vulkan_video_tooltip(
                                    &cfg.local.vulkan_video_decode_codecs,
                                    &cfg.local.vulkan_video_encode_codecs,
                                );
                                let local_load = format_load_summary(
                                    &locale,
                                    cfg.local.cpu_usage_pct,
                                    cfg.local.gpu_usage_pct,
                                    None,
                                );
                                let local_hw_decoders = cfg.local.hw_decoders.clone();
                                let dispatcher_socket = cfg.dispatcher_socket.clone();
                                let dispatcher_socket_child = dispatcher_socket.clone();
                                let shim_path = cfg.shim_path.clone();
                                let shim_path_child = shim_path.clone();
                                let worker_env_warning = worker_only_env_access_issue(&cfg).map(|reason| {
                                    tt_with(
                                        context,
                                        "Cluster.transcodeEnvNotReadable",
                                        &[("reason", reason.trim_end_matches('.'))],
                                    )
                                });

                                Some(view! {
                                    <div class="af-cluster-tc-runtime">
                                        {worker_env_warning.map(|text| {
                                            view! {
                                                <div
                                                    role="status"
                                                    data-testid="transcode-shim-warning"
                                                    class="af-v2-callout af-cluster-inline-callout"
                                                    data-tone="warn"
                                                >
                                                    <Icon name=IconName::TriangleAlert />
                                                    <p class="af-v2-callout-body">{text}</p>
                                                </div>
                                            }
                                        })}
                                        <div class="af-cluster-tc-health">
                                            <div class="af-cluster-tc-health-chips">
                                                <span
                                                    class="af-v2-chip af-cluster-chip-inline"
                                                    data-tone=dispatcher_badge.1
                                                >
                                                    <span class="af-v2-dot" data-tone=dispatcher_badge.1 aria-hidden="true"></span>
                                                    {move || tt(context, dispatcher_badge.0)}
                                                </span>
                                                <span
                                                    class="af-v2-chip af-cluster-chip-inline"
                                                    data-tone=shim_badge.1
                                                >
                                                    <span class="af-v2-dot" data-tone=shim_badge.1 aria-hidden="true"></span>
                                                    {move || tt(context, shim_badge.0)}
                                                </span>
                                                <span
                                                    class="af-v2-chip af-cluster-chip-inline"
                                                    data-tone=worker_badge.1
                                                >
                                                    <span class="af-v2-dot" data-tone=worker_badge.1 aria-hidden="true"></span>
                                                    {move || tt(context, worker_badge.0)}
                                                </span>
                                                {local_hw_verified.then(|| {
                                                    view! {
                                                        <span class="af-v2-chip af-cluster-chip-inline" data-tone="ok">
                                                            {move || tt(context, "Cluster.transcodeHwVerifiedBadge")}
                                                        </span>
                                                    }
                                                })}
                                                {local_adapt_badge.map(|badge_key| {
                                                    view! {
                                                        <span class="af-v2-chip af-cluster-chip-inline">
                                                            {move || tt(context, badge_key)}
                                                        </span>
                                                    }
                                                })}
                                                {local_vulkan_compute.then(|| {
                                                    view! {
                                                        <span
                                                            class="af-v2-chip af-cluster-chip-inline"
                                                            data-tone="ok"
                                                            data-testid="transcode-local-vulkan-compute-badge"
                                                            title=local_vulkan_compute_title
                                                        >
                                                            {move || tt(context, "Cluster.transcodeVulkanComputeBadge")}
                                                        </span>
                                                    }
                                                })}
                                                {local_vulkan_video.then(|| {
                                                    view! {
                                                        <span
                                                            class="af-v2-chip af-cluster-chip-inline"
                                                            data-testid="transcode-local-vulkan-video-badge"
                                                            title=local_vulkan_video_title
                                                        >
                                                            {move || tt(context, "Cluster.transcodeVulkanVideoBadge")}
                                                        </span>
                                                    }
                                                })}
                                            </div>
                                            {local_load.map(|load_text| {
                                                view! {
                                                    <span
                                                        data-testid="transcode-local-load"
                                                        class="af-v2-mono af-cluster-load-meta"
                                                    >
                                                        {load_text}
                                                    </span>
                                                }
                                            })}
                                        </div>
                                        <dl class="af-v2-facts af-cluster-tc-facts" data-cols="2">
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">
                                                    {move || tt(context, "Cluster.transcodeDispatcherSocketLabel")}
                                                </dt>
                                                <dd class="af-v2-fact-value">
                                                    <span class="af-v2-mono" title=dispatcher_socket>
                                                        {dispatcher_socket_child}
                                                    </span>
                                                </dd>
                                            </div>
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">
                                                    {move || tt(context, "Cluster.transcodeShimPathLabel")}
                                                </dt>
                                                <dd class="af-v2-fact-value">
                                                    <span class="af-v2-mono" title=shim_path>
                                                        {shim_path_child}
                                                    </span>
                                                </dd>
                                            </div>
                                        </dl>
                                        {(!local_hw_decoders.is_empty()).then(|| {
                                            let decoders_text = local_hw_decoders.join(" · ");
                                            view! {
                                                <div
                                                    data-testid="transcode-local-hw-decoders"
                                                    class="af-cluster-tc-decoders"
                                                >
                                                    <span class="af-v2-fact-label">
                                                        {move || tt(context, "Cluster.transcodeHwDecodersLabel")}
                                                    </span>
                                                    <span class="af-v2-mono">{decoders_text}</span>
                                                </div>
                                            }
                                        })}
                                    </div>
                                })
                            }}
                        </div>
                    </div>
                </Show>
            </section>

            <Show when=move || has_config.get()>

                // 2. Peer transcode workers
                <section
                    data-testid="transcode-workers-list"
                    class="af-v2-section"
                >
                    <div class="af-v2-section-head">
                        <div class="af-cluster-sec-title">
                            <h3>{move || tt(context, "Cluster.transcodeWorkersHeading")}</h3>
                            <p class="af-v2-section-desc">
                                {move || tt(context, "Cluster.transcodeWorkersDescription")}
                            </p>
                        </div>
                    </div>

                    <Show
                        when=move || !worker_ids.with(Vec::is_empty)
                        fallback=move || {
                            view! {
                                <div class="af-v2-panel">
                                    <EmptyState
                                        title="Cluster.transcodeWorkersEmptyTitle"
                                        description="Cluster.transcodeWorkersEmptyDescription"
                                    />
                                </div>
                            }
                        }
                    >
                        <div class="af-v2-panel">
                            <For
                                each=move || worker_ids.get()
                                key=|id| id.clone()
                                children=move |link_id| {
                                    view! {
                                        <TranscodeWorkerCard
                                            link_id=link_id
                                            state=state
                                            peers=peers
                                            busy_action=busy_action
                                            on_save=on_save_worker
                                            on_run_parity=on_run_parity
                                        />
                                    }
                                }
                            />
                        </div>
                    </Show>
                </section>

                // 3. jellyfin-ffmpeg version alignment
                <section
                    data-testid="transcode-version-alignment"
                    class="af-v2-section"
                >
                    <div class="af-v2-section-head">
                        <div class="af-cluster-sec-title">
                            <h3>{move || tt(context, "Cluster.transcodeVersionHeading")}</h3>
                            <p class="af-v2-section-desc">
                                {move || tt(context, "Cluster.transcodeVersionDescription")}
                            </p>
                        </div>
                    </div>

                    <Show when=move || !mismatch_banners.with(Vec::is_empty)>
                        <div class="af-cluster-stack-sm af-cluster-mb-sm">
                            <For
                                each=move || mismatch_banners.get()
                                key=|(link_id, _)| link_id.clone()
                                children=move |(link_id, _)| {
                                    let link_id_store = StoredValue::new(link_id.clone());
                                    let testid = format!("transcode-mismatch-banner-{link_id}");
                                    view! {
                                        <div
                                            role="alert"
                                            data-testid=testid
                                            class="af-v2-callout"
                                            data-tone="warn"
                                        >
                                            <Icon name=IconName::TriangleAlert />
                                            <p class="af-v2-callout-body">
                                                {move || {
                                                    link_id_store.with_value(|id| {
                                                        mismatch_banners.with(|list| {
                                                            list.iter()
                                                                .find(|(k, _)| k == id)
                                                                .map(|(_, msg)| msg.clone())
                                                                .unwrap_or_default()
                                                        })
                                                    })
                                                }}
                                            </p>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </Show>

                    <div class="af-v2-panel">
                        <div
                            class="af-v2-table-wrap"
                            tabindex="0"
                            role="region"
                            aria-label=move || tt(context, "Cluster.transcodeVersionHeading")
                        >
                            <table class="af-v2-table af-cluster-align-table">
                                <thead>
                                    <tr>
                                        <th>{move || tt(context, "Cluster.transcodeColServer")}</th>
                                        <th class="af-cluster-align-role">{move || tt(context, "Cluster.transcodeColRole")}</th>
                                        <th class="af-cluster-align-version">{move || tt(context, "Cluster.transcodeColFfmpegVersion")}</th>
                                        <th>{move || tt(context, "Cluster.transcodeColRenderNode")}</th>
                                        <th class="af-cluster-align-encoders">{move || tt(context, "Cluster.transcodeColEncoders")}</th>
                                        <th class="af-cluster-col-right af-cluster-align-state">
                                            {move || tt(context, "Cluster.transcodeColAlignment")}
                                        </th>
                                    </tr>
                                </thead>
                                <tbody>
                                    <tr data-testid="transcode-version-row-local">
                                        <td>
                                            <span class="af-v2-name">
                                                {move || {
                                                    let locale = crate::tabs::l10n::locale(context);
                                                    local_align_data.with(|d| {
                                                        let name = d
                                                            .as_ref()
                                                            .map(|row| row.server_name.trim())
                                                            .unwrap_or("");
                                                        if name.is_empty() {
                                                            translate(&locale, "Cluster.transcodeLocalDefaultName")
                                                        } else {
                                                            name.to_string()
                                                        }
                                                    })
                                                }}
                                            </span>
                                        </td>
                                        <td class="af-cluster-muted af-cluster-align-role">
                                            {move || tt(context, "Cluster.transcodeRoleLocal")}
                                        </td>
                                        <td class="af-v2-mono af-cluster-align-version">
                                            <div>
                                                {move || {
                                                    let locale = crate::tabs::l10n::locale(context);
                                                    parenthetical_cell(&local_align_data.with(|d| match d.as_ref() {
                                                        Some(row) => format_ffmpeg_version(
                                                            &locale,
                                                            row.package_version.as_deref(),
                                                            row.ffmpeg_version.as_deref(),
                                                        ),
                                                        None => translate(&locale, "Not reported"),
                                                    }))
                                                }}
                                            </div>
                                            {move || {
                                                local_align_data
                                                    .with(|d| d.as_ref().and_then(|r| r.package_name.clone()))
                                                    .map(|pkg| {
                                                        view! {
                                                            <div class="af-cluster-submeta af-cluster-align-pkg">{pkg}</div>
                                                        }
                                                    })
                                            }}
                                        </td>
                                        <td class="af-v2-mono">
                                            {move || {
                                                let locale = crate::tabs::l10n::locale(context);
                                                parenthetical_cell(&local_align_data.with(|d| match d.as_ref() {
                                                    Some(row) => {
                                                        let info = LocalTranscodeInfoView {
                                                            render_nodes: row.render_nodes.clone(),
                                                            primary_render_node: row.primary_render_node.clone(),
                                                            ..Default::default()
                                                        };
                                                        format_local_render_node(&locale, &info)
                                                    }
                                                    None => translate(&locale, "Not reported"),
                                                }))
                                            }}
                                        </td>
                                        <td class="af-v2-mono af-cluster-align-encoders">
                                            {move || {
                                                let locale = crate::tabs::l10n::locale(context);
                                                local_align_data.with(|d| match d.as_ref() {
                                                    Some(row) if !row.encoders.is_empty() => {
                                                        row.encoders.join(", ")
                                                    }
                                                    _ => translate(&locale, "Not reported"),
                                                })
                                            }}
                                        </td>
                                        <td class="af-cluster-col-right af-cluster-align-state">
                                            {move || {
                                                let (local_needs_update, any_mismatch) = local_align_data
                                                    .with(|d| {
                                                        d.as_ref()
                                                            .map(|r| (r.local_needs_update, r.any_mismatch))
                                                            .unwrap_or((false, false))
                                                    });
                                                if local_needs_update {
                                                    let local_path = peer_package_update_path(None);
                                                    view! {
                                                        <div class="af-cluster-align-cell">
                                                            <span class="af-v2-status" data-tone="warn">
                                                                <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                                                {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                                            </span>
                                                            <button
                                                                type="button"
                                                                data-testid="transcode-align-local-button"
                                                                class="af-v2-btn af-v2-btn--sm"
                                                                data-tone="warn"
                                                                aria-label=move || tt(context, "Cluster.transcodeAlignUpdateLocalAria")
                                                                disabled=move || align_busy.with(|set| set.contains("local"))
                                                                on:click=move |_| {
                                                                    submit_align_update.run(AlignAction::UpdateLocal {
                                                                        path: local_path.clone(),
                                                                    });
                                                                }
                                                            >
                                                                {move || {
                                                                    if align_busy.with(|set| set.contains("local")) {
                                                                        tt(context, "Cluster.transcodeAlignUpdating")
                                                                    } else {
                                                                        tt(context, "Cluster.transcodeAlignUpdateAction")
                                                                    }
                                                                }}
                                                            </button>
                                                        </div>
                                                    }.into_any()
                                                } else if any_mismatch {
                                                    view! {
                                                        <span class="af-v2-status" data-tone="idle">
                                                            <span class="af-v2-dot" data-tone="idle" aria-hidden="true"></span>
                                                            {move || tt(context, "Cluster.transcodeAlignLocalNewer")}
                                                        </span>
                                                    }.into_any()
                                                } else {
                                                    view! {
                                                        <span class="af-v2-status" data-tone="ok">
                                                            <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                                                            {move || tt(context, "Cluster.transcodeAlignMatched")}
                                                        </span>
                                                    }.into_any()
                                                }
                                            }}
                                        </td>
                                    </tr>
                                    <For
                                        each=move || worker_ids.get()
                                        key=|id| id.clone()
                                        children=move |link_id| {
                                            view! {
                                                <TranscodeVersionAlignRow
                                                    link_id=link_id
                                                    state=state
                                                    peers=peers
                                                    align_busy=align_busy
                                                    submit_align_update=submit_align_update
                                                />
                                            }
                                        }
                                    />
                                </tbody>
                            </table>
                        </div>
                    </div>
                </section>

                // 4. Recent transcode jobs
                <section
                    data-testid="transcode-recent-jobs"
                    class="af-v2-section"
                >
                    <div class="af-v2-section-head">
                        <div class="af-cluster-sec-title">
                            <h3>{move || tt(context, "Cluster.transcodeJobsHeading")}</h3>
                            <p class="af-v2-section-desc">
                                {move || tt(context, "Cluster.transcodeJobsDescription")}
                            </p>
                        </div>
                    </div>

                    <Show
                        when=move || has_jobs.get()
                        fallback=move || {
                            view! {
                                <div class="af-v2-panel">
                                    <EmptyState
                                        title="Cluster.transcodeJobsEmptyTitle"
                                        description="Cluster.transcodeJobsEmptyDescription"
                                    />
                                </div>
                            }
                        }
                    >
                        <div class="af-v2-panel">
                            <div
                                class="af-v2-table-wrap"
                                tabindex="0"
                                role="region"
                                aria-label=move || tt(context, "Cluster.transcodeJobsHeading")
                            >
                                <table class="af-v2-table">
                                    <thead>
                                        <tr>
                                            <th>{move || tt(context, "Cluster.transcodeJobColApp")}</th>
                                            <th>{move || tt(context, "Cluster.transcodeJobColTarget")}</th>
                                            <th>{move || tt(context, "Cluster.transcodeJobColStarted")}</th>
                                            <th>{move || tt(context, "Cluster.transcodeJobColEnded")}</th>
                                            <th>{move || tt(context, "Cluster.transcodeJobColDuration")}</th>
                                            <th>{move || tt(context, "Cluster.transcodeJobColExitCode")}</th>
                                            <th class="af-cluster-nowrap-desktop">{move || tt(context, "Cluster.transcodeJobColRequestId")}</th>
                                        </tr>
                                    </thead>
                                    <tbody>
                                        <For
                                            each=move || job_ids.get()
                                            key=|id| id.clone()
                                            children=move |job_id| {
                                                view! {
                                                    <TranscodeRecentJobRow
                                                        job_id=job_id
                                                        state=state
                                                    />
                                                }
                                            }
                                        />
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    </Show>
                </section>
            </Show>
        </div>
    }
}

#[component]
fn TranscodeVersionAlignRow(
    link_id: String,
    state: RwSignal<TranscodeSectionState>,
    peers: Signal<Vec<PeerLinkView>>,
    align_busy: RwSignal<BTreeSet<String>>,
    submit_align_update: Callback<AlignAction>,
) -> impl IntoView {
    let context = app();
    let link_id_store = StoredValue::new(link_id.clone());
    let row_testid = format!("transcode-version-row-{link_id}");

    let row_data = Memo::new(move |_| {
        link_id_store.with_value(|id| {
            state.with(|s| {
                let worker = s
                    .config
                    .as_ref()
                    .and_then(|cfg| cfg.workers.iter().find(|w| w.link_id == *id))?;
                let align_action = peers.with(|live_peers| {
                    let live_peer = live_peers.iter().find(|p| p.id == worker.link_id);
                    resolve_align_action_for_peer(worker, live_peer)
                });
                Some(WorkerAlignRowData {
                    peer_name: worker.peer_name.clone(),
                    link_state: worker.link_state.clone(),
                    package_version: worker.package_version.clone(),
                    ffmpeg_version: worker.ffmpeg_version.clone(),
                    render_node: worker.render_node.clone(),
                    encoders: worker.encoders.clone(),
                    ffmpeg_mismatch: worker.ffmpeg_mismatch,
                    align_action,
                })
            })
        })
    });

    let align_cell_state = Memo::new(move |_| {
        row_data.with(|d| {
            d.as_ref().map(|r| {
                (
                    r.align_action.clone(),
                    r.ffmpeg_mismatch,
                    r.package_version.is_some() || r.ffmpeg_version.is_some(),
                )
            })
        })
    });

    view! {
        <tr data-testid=row_testid>
            <td>
                <span class="af-v2-name">
                    {move || {
                        row_data.with(|d| {
                            d.as_ref()
                                .map(|r| r.peer_name.clone())
                                .unwrap_or_default()
                        })
                    }}
                </span>
                {move || {
                    let link_state = row_data.with(|d| {
                        d.as_ref()
                            .filter(|r| r.link_state != "active")
                            .map(|r| r.link_state.clone())
                    })?;
                    let (state_key, state_tone) = status_presentation(&link_state);
                    let state_v2_tone = v2_tone(state_tone);
                    Some(view! {
                        <div class="af-cluster-submeta">
                            <span class="af-v2-status" data-tone=state_v2_tone>
                                <span class="af-v2-dot" data-tone=state_v2_tone aria-hidden="true"></span>
                                {move || tt(context, state_key)}
                            </span>
                        </div>
                    })
                }}
            </td>
            <td class="af-cluster-muted af-cluster-align-role">
                {move || tt(context, "Cluster.transcodeRoleWorker")}
            </td>
            <td class="af-v2-mono af-cluster-align-version">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    parenthetical_cell(&row_data.with(|d| match d.as_ref() {
                        Some(r) => format_ffmpeg_version(
                            &locale,
                            r.package_version.as_deref(),
                            r.ffmpeg_version.as_deref(),
                        ),
                        None => translate(&locale, "Not reported"),
                    }))
                }}
            </td>
            <td class="af-v2-mono">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    row_data.with(|d| {
                        d.as_ref()
                            .and_then(|r| r.render_node.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| translate(&locale, "Not reported"))
                    })
                }}
            </td>
            <td class="af-v2-mono af-cluster-align-encoders">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    row_data.with(|d| match d.as_ref() {
                        Some(r) if !r.encoders.is_empty() => r.encoders.join(", "),
                        _ => translate(&locale, "Not reported"),
                    })
                }}
            </td>
            <td class="af-cluster-col-right af-cluster-align-state">
                {move || {
                    let (align_action, ffmpeg_mismatch, has_version) = align_cell_state.get()?;
                    let row_link_id = link_id_store.get_value();
                    Some(match align_action {
                        AlignAction::UpdateLocal { path } => {
                            view! {
                                <div class="af-cluster-align-cell">
                                    <span class="af-v2-status" data-tone="warn">
                                        <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                        {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                    </span>
                                    <button
                                        type="button"
                                        class="af-v2-btn af-v2-btn--sm"
                                        data-tone="warn"
                                        aria-label=move || tt(context, "Cluster.transcodeAlignUpdateLocalAria")
                                        disabled=move || align_busy.with(|set| set.contains("local"))
                                        on:click=move |_| {
                                            submit_align_update.run(AlignAction::UpdateLocal {
                                                path: path.clone(),
                                            });
                                        }
                                    >
                                        {move || {
                                            if align_busy.with(|set| set.contains("local")) {
                                                tt(context, "Cluster.transcodeAlignUpdating")
                                            } else {
                                                tt(context, "Cluster.transcodeAlignUpdateAction")
                                            }
                                        }}
                                    </button>
                                </div>
                            }.into_any()
                        }
                        AlignAction::UpdatePeer {
                            link_id,
                            peer_name: target_peer,
                            path,
                        } => {
                            let busy_key = format!("peer:{link_id}");
                            let busy_key_label = busy_key.clone();
                            let peer_aria = target_peer.clone();
                            let test_id = format!("transcode-align-peer-{link_id}");
                            view! {
                                <div class="af-cluster-align-cell">
                                    <span class="af-v2-status" data-tone="warn">
                                        <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                        {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                    </span>
                                    <button
                                        type="button"
                                        data-testid=test_id
                                        class="af-v2-btn af-v2-btn--sm"
                                        data-tone="warn"
                                        aria-label=move || {
                                            tt_with(
                                                context,
                                                "Cluster.transcodeAlignUpdatePeerAria",
                                                &[("peer", &peer_aria)],
                                            )
                                        }
                                        disabled=move || align_busy.with(|set| set.contains(&busy_key))
                                        on:click=move |_| {
                                            submit_align_update.run(AlignAction::UpdatePeer {
                                                link_id: link_id.clone(),
                                                peer_name: target_peer.clone(),
                                                path: path.clone(),
                                            });
                                        }
                                    >
                                        {move || {
                                            if align_busy.with(|set| set.contains(&busy_key_label)) {
                                                tt(context, "Cluster.transcodeAlignUpdating")
                                            } else {
                                                tt(context, "Cluster.transcodeAlignUpdateAction")
                                            }
                                        }}
                                    </button>
                                </div>
                            }.into_any()
                        }
                        AlignAction::DisabledMissingUpdatesGrant {
                            peer_name: target_peer,
                            reason_key,
                        } => {
                            let reason_id = format!(
                                "transcode-align-reason-{}",
                                dom_safe_id(&row_link_id)
                            );
                            let reason_id_ref = reason_id.clone();
                            let peer_aria = target_peer.clone();
                            view! {
                                <div class="af-cluster-align-stack">
                                    <div class="af-cluster-align-cell">
                                        <span class="af-v2-status" data-tone="warn">
                                            <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                            {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                        </span>
                                        <button
                                            type="button"
                                            data-testid=format!("transcode-align-disabled-{row_link_id}")
                                            class="af-v2-btn af-v2-btn--sm"
                                            disabled=true
                                            title=move || tt(context, reason_key)
                                            aria-describedby=reason_id_ref
                                            aria-label=move || {
                                                tt_with(
                                                    context,
                                                    "Cluster.transcodeAlignUpdatePeerAria",
                                                    &[("peer", &peer_aria)],
                                                )
                                            }
                                        >
                                            {move || tt(context, "Cluster.transcodeAlignUpdateAction")}
                                        </button>
                                    </div>
                                    <span
                                        id=reason_id
                                        class="af-cluster-warn-note"
                                    >
                                        {move || tt(context, reason_key)}
                                    </span>
                                </div>
                            }.into_any()
                        }
                        AlignAction::DisabledLinkUnavailable {
                            peer_name: target_peer,
                            reason_key,
                        } => {
                            let reason_id = format!(
                                "transcode-align-reason-{}",
                                dom_safe_id(&row_link_id)
                            );
                            let reason_id_ref = reason_id.clone();
                            let peer_for_reason = target_peer.clone();
                            let peer_for_title = target_peer.clone();
                            view! {
                                <div class="af-cluster-align-stack">
                                    <div class="af-cluster-align-cell">
                                        <span class="af-v2-status" data-tone="warn">
                                            <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                            {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                        </span>
                                        <button
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            disabled=true
                                            title=move || {
                                                tt_with(
                                                    context,
                                                    reason_key,
                                                    &[("peer", &peer_for_title)],
                                                )
                                            }
                                            aria-describedby=reason_id_ref
                                        >
                                            {move || tt(context, "Cluster.transcodeAlignUpdateAction")}
                                        </button>
                                    </div>
                                    <span
                                        id=reason_id
                                        class="af-cluster-warn-note"
                                    >
                                        {move || {
                                            tt_with(
                                                context,
                                                reason_key,
                                                &[("peer", &peer_for_reason)],
                                            )
                                        }}
                                    </span>
                                </div>
                            }.into_any()
                        }
                        AlignAction::None => {
                            if ffmpeg_mismatch {
                                view! {
                                    <span class="af-v2-status" data-tone="warn">
                                        <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                        {move || tt(context, "Cluster.transcodeAlignDiffers")}
                                    </span>
                                }.into_any()
                            } else if has_version {
                                view! {
                                    <span class="af-v2-status" data-tone="ok">
                                        <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                                        {move || tt(context, "Cluster.transcodeAlignMatched")}
                                    </span>
                                }.into_any()
                            } else {
                                view! {
                                    <span class="af-v2-status" data-tone="idle">
                                        <span class="af-v2-dot" data-tone="idle" aria-hidden="true"></span>
                                        {move || tt(context, "Cluster.transcodeAlignUnknown")}
                                    </span>
                                }.into_any()
                            }
                        }
                    })
                }}
            </td>
        </tr>
    }
}

#[component]
fn TranscodeAppCard(
    app_id: String,
    state: RwSignal<TranscodeSectionState>,
    busy_action: RwSignal<TranscodeAction>,
    on_toggle: Callback<(String, String, bool)>,
) -> impl IntoView {
    let context = app();
    let app_id_store = StoredValue::new(app_id.clone());
    let safe_dom = dom_safe_id(&app_id);
    let card_testid = StoredValue::new(format!("transcode-app-card-{app_id}"));
    let installed_testid = StoredValue::new(format!("transcode-app-installed-{app_id}"));
    let shim_status_testid = StoredValue::new(format!("transcode-app-shim-status-{app_id}"));
    let toggle_testid = StoredValue::new(format!("transcode-app-toggle-{app_id}"));
    let toggle_input_id = StoredValue::new(format!("cluster-transcode-app-toggle-{safe_dom}"));
    let hint_testid = StoredValue::new(format!("transcode-app-not-installed-hint-{app_id}"));
    let hint_id = StoredValue::new(format!("cluster-transcode-app-hint-{safe_dom}"));
    let warning_testid = StoredValue::new(format!("transcode-app-warning-{app_id}"));

    let app_entry = Memo::new(move |_| {
        app_id_store.with_value(|id| {
            state.with(|s| {
                s.config.as_ref().and_then(|cfg| {
                    effective_transcode_apps(cfg)
                        .into_iter()
                        .find(|entry| entry.app == *id)
                })
            })
        })
    });
    let shim_path = Memo::new(move |_| {
        state.with(|s| {
            s.config
                .as_ref()
                .map(|cfg| cfg.shim_path.clone())
                .unwrap_or_default()
        })
    });
    let has_entry = Memo::new(move |_| app_entry.with(Option::is_some));
    let display_name = Memo::new(move |_| {
        app_id_store.with_value(|id| {
            app_entry
                .with(|entry| app_display_name(id, entry.as_ref().map(|e| e.display_name.as_str())))
        })
    });
    let is_toggling = Memo::new(move |_| {
        app_id_store.with_value(|id| {
            matches!(
                busy_action.get(),
                TranscodeAction::ToggleApp(ref active) if active == id
            )
        })
    });
    let problems = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        let shim = shim_path.get();
        app_entry.with(|entry| {
            let Some(app) = entry.as_ref() else {
                return Vec::new();
            };
            app_shim_problems(app, &shim)
                .into_iter()
                .map(|problem| format_app_shim_problem(&locale, app, &problem))
                .collect::<Vec<_>>()
        })
    });

    view! {
        <Show when=move || has_entry.get()>
            <article
                data-testid=card_testid.get_value()
                class="af-cluster-worker"
            >
                <div class="af-cluster-worker-head">
                    <h4 class="af-cluster-worker-name">{move || display_name.get()}</h4>
                    {move || {
                        let installed = app_entry.with(|e| e.as_ref().is_some_and(|a| a.installed));
                        let (label_key, tone) = if installed {
                            ("Cluster.transcodeAppInstalled", "ok")
                        } else {
                            ("Cluster.transcodeAppNotInstalled", "idle")
                        };
                        view! {
                            <span
                                data-testid=installed_testid.get_value()
                                class="af-v2-chip af-cluster-chip-inline"
                                data-tone=tone
                            >
                                <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                {move || tt(context, label_key)}
                            </span>
                        }
                    }}
                    {move || {
                        let app = app_entry.get()?;
                        (app.installed || app.enabled).then(|| {
                            let (status_key, status_tone) = app_shim_status_presentation(&app);
                            view! {
                                <span
                                    data-testid=shim_status_testid.get_value()
                                    class="af-v2-chip af-cluster-chip-inline"
                                    data-tone=status_tone
                                >
                                    <span class="af-v2-dot" data-tone=status_tone aria-hidden="true"></span>
                                    {move || tt(context, status_key)}
                                </span>
                            }
                        })
                    }}
                    <div class="af-cluster-worker-jobs">
                        <Show when=move || is_toggling.get()>
                            <span class="af-cluster-busy-note">
                                {move || tt(context, "Cluster.transcodeSwitchUpdating")}
                            </span>
                        </Show>
                        <input
                            id=toggle_input_id.get_value()
                            type="checkbox"
                            role="switch"
                            data-testid=toggle_testid.get_value()
                            class="af-v2-switch"
                            aria-checked=move || {
                                if app_entry.with(|e| e.as_ref().is_some_and(|a| a.enabled)) {
                                    "true"
                                } else {
                                    "false"
                                }
                            }
                            aria-label=move || {
                                let name = display_name.get();
                                tt_with(context, "Cluster.transcodeAppToggleAria", &[("app", &name)])
                            }
                            aria-describedby=move || {
                                app_entry
                                    .with(|e| e.as_ref().is_some_and(|a| !a.installed))
                                    .then(|| hint_id.get_value())
                            }
                            title=move || {
                                let not_installed =
                                    app_entry.with(|e| e.as_ref().is_some_and(|a| !a.installed));
                                if not_installed {
                                    let name = display_name.get();
                                    tt_with(
                                        context,
                                        "Cluster.transcodeAppNotInstalledHint",
                                        &[("app", &name)],
                                    )
                                } else {
                                    String::new()
                                }
                            }
                            disabled=move || {
                                busy_action.get() != TranscodeAction::Idle
                                    || app_entry
                                        .with(|e| e.as_ref().is_none_or(|a| !can_toggle_app(a)))
                            }
                            prop:checked=move || {
                                let _ = busy_action.get();
                                app_entry.with(|e| e.as_ref().is_some_and(|a| a.enabled))
                            }
                            on:change=move |_| {
                                let current_enabled = app_entry
                                    .with_untracked(|e| e.as_ref().is_some_and(|a| a.enabled));
                                on_toggle.run((
                                    app_id_store.get_value(),
                                    display_name.get_untracked(),
                                    !current_enabled,
                                ));
                            }
                        />
                    </div>
                </div>

                {move || {
                    let not_installed =
                        app_entry.with(|e| e.as_ref().is_some_and(|a| !a.installed));
                    not_installed.then(|| {
                        let name = display_name.get();
                        let hint_text = tt_with(
                            context,
                            "Cluster.transcodeAppNotInstalledHint",
                            &[("app", &name)],
                        );
                        view! {
                            <p
                                id=hint_id.get_value()
                                data-testid=hint_testid.get_value()
                                class="af-cluster-submeta af-cluster-worker-note"
                            >
                                {hint_text}
                            </p>
                        }
                    })
                }}

                {move || {
                    let messages = problems.get();
                    (!messages.is_empty()).then(|| {
                        view! {
                            <div class="af-cluster-stack-sm">
                                {messages
                                    .into_iter()
                                    .map(|text| {
                                        view! {
                                            <div
                                                role="status"
                                                data-testid=warning_testid.get_value()
                                                class="af-v2-callout af-cluster-worker-callout"
                                                data-tone="warn"
                                            >
                                                <Icon name=IconName::TriangleAlert />
                                                <p class="af-v2-callout-body">{text}</p>
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        }
                    })
                }}

                {move || {
                    let app = app_entry.get()?;
                    let transcode_dir = app
                        .transcode_dir
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let running_ffmpeg = app
                        .running_ffmpeg
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let show_facts = app.installed
                        || app.enabled
                        || transcode_dir.is_some()
                        || running_ffmpeg.is_some();
                    show_facts.then(|| {
                        let (status_key, status_tone) = app_shim_status_presentation(&app);
                        view! {
                            <div class="af-cluster-worker-fields">
                                <div class="af-cluster-worker-facts">
                                    <div class="af-v2-field">
                                        <span class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.transcodeAppTranscodeDirLabel")}
                                        </span>
                                        {match transcode_dir {
                                            Some(dir) => {
                                                let dir_title = dir.clone();
                                                view! {
                                                    <span
                                                        class="af-v2-mono af-cluster-field-val"
                                                        title=dir_title
                                                    >
                                                        {dir}
                                                    </span>
                                                }
                                                .into_any()
                                            }
                                            None => view! {
                                                <span class="af-cluster-faint">"—"</span>
                                            }
                                            .into_any(),
                                        }}
                                    </div>

                                    <div class="af-v2-field">
                                        <span class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.transcodeAppShimStatusLabel")}
                                        </span>
                                        <span class="af-v2-status af-cluster-field-val" data-tone=status_tone>
                                            <span class="af-v2-dot" data-tone=status_tone aria-hidden="true"></span>
                                            {move || tt(context, status_key)}
                                        </span>
                                    </div>

                                    <div class="af-v2-field">
                                        <span class="af-v2-fact-label">
                                            {move || tt(context, "Cluster.transcodeAppRunningFfmpegLabel")}
                                        </span>
                                        {match running_ffmpeg {
                                            Some(ffmpeg) => {
                                                let ffmpeg_title = ffmpeg.clone();
                                                view! {
                                                    <span
                                                        class="af-v2-mono af-cluster-field-val"
                                                        title=ffmpeg_title
                                                    >
                                                        {ffmpeg}
                                                    </span>
                                                }
                                                .into_any()
                                            }
                                            None => view! {
                                                <span class="af-cluster-faint">"—"</span>
                                            }
                                            .into_any(),
                                        }}
                                    </div>
                                </div>
                            </div>
                        }
                    })
                }}
            </article>
        </Show>
    }
}

#[component]
fn TranscodeRecentJobRow(job_id: String, state: RwSignal<TranscodeSectionState>) -> impl IntoView {
    let context = app();
    let job_id_store = StoredValue::new(job_id.clone());
    let row_testid = format!("transcode-job-row-{job_id}");
    let source_app_testid = StoredValue::new(format!("transcode-job-source-app-{job_id}"));

    let job_memo = Memo::new(move |_| {
        job_id_store.with_value(|id| {
            state.with(|s| {
                s.config
                    .as_ref()
                    .and_then(|cfg| cfg.recent_jobs.iter().find(|j| j.id == *id).cloned())
            })
        })
    });

    let is_running = Memo::new(move |_| {
        job_memo.with(|j| {
            j.as_ref().is_some_and(|job| {
                job.ended_at
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
            })
        })
    });

    view! {
        <tr data-testid=row_testid>
            <td class="af-cluster-nowrap">
                {move || {
                    let app_label = job_memo.with(|j| {
                        j.as_ref()
                            .and_then(|job| format_job_source_app(job.source_app.as_deref()))
                    });
                    match app_label {
                        Some(label) => view! {
                            <span
                                data-testid=source_app_testid.get_value()
                                class="af-v2-chip af-cluster-chip-inline"
                            >
                                {label}
                            </span>
                        }
                        .into_any(),
                        None => view! {
                            <span class="af-cluster-faint">"—"</span>
                        }
                        .into_any(),
                    }
                }}
            </td>
            <td>
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    job_memo.with(|j| {
                        j.as_ref()
                            .map(|job| format_job_target(&locale, job))
                            .unwrap_or_default()
                    })
                }}
            </td>
            <td class="af-cluster-tabular af-cluster-nowrap">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    job_memo.with(|j| {
                        j.as_ref()
                            .map(|job| af_web_core::format::humanize_value(&job.started_at, &locale))
                            .unwrap_or_default()
                    })
                }}
            </td>
            <td class="af-cluster-tabular af-cluster-nowrap">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    job_memo.with(|j| {
                        j.as_ref()
                            .and_then(|job| {
                                job.ended_at
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(|ended| af_web_core::format::humanize_value(ended, &locale))
                            })
                            .unwrap_or_else(|| "—".to_string())
                    })
                }}
            </td>
            <td class=move || {
                if is_running.get() {
                    "af-cluster-nowrap af-cluster-faint"
                } else {
                    "af-cluster-tabular af-cluster-nowrap"
                }
            }>
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    job_memo.with(|j| {
                        j.as_ref()
                            .map(|job| {
                                format_job_duration(
                                    &locale,
                                    &job.started_at,
                                    job.ended_at.as_deref(),
                                )
                            })
                            .unwrap_or_else(|| "—".to_string())
                    })
                }}
            </td>
            <td class="af-cluster-nowrap">
                {move || {
                    let locale = crate::tabs::l10n::locale(context);
                    let (exit_label, exit_tone) = job_memo.with(|j| {
                        j.as_ref()
                            .map(|job| {
                                job_exit_presentation(
                                    &locale,
                                    job.exit_code,
                                    job.ended_at.as_deref(),
                                )
                            })
                            .unwrap_or_else(|| (String::new(), "muted"))
                    });
                    let exit_v2_tone = v2_tone(exit_tone);
                    view! {
                        <span class="af-v2-status" data-tone=exit_v2_tone>
                            <span class="af-v2-dot" data-tone=exit_v2_tone aria-hidden="true"></span>
                            {exit_label}
                        </span>
                    }
                }}
            </td>
            <td class="af-v2-mono af-cluster-muted af-cluster-nowrap-desktop">
                {move || {
                    job_memo.with(|j| {
                        j.as_ref()
                            .and_then(|job| {
                                job.request_id
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                            })
                            .unwrap_or_else(|| "—".to_string())
                    })
                }}
            </td>
        </tr>
    }
}

#[component]
fn TranscodeWorkerCard(
    link_id: String,
    state: RwSignal<TranscodeSectionState>,
    peers: Signal<Vec<PeerLinkView>>,
    busy_action: RwSignal<TranscodeAction>,
    on_save: Callback<(String, String, Vec<String>)>,
    on_run_parity: Callback<(String, String)>,
) -> impl IntoView {
    let context = app();
    let link_id_store = StoredValue::new(link_id.clone());

    let worker = Memo::new(move |_| {
        link_id_store.with_value(|id| {
            state.with(|s| {
                s.config
                    .as_ref()
                    .and_then(|cfg| cfg.workers.iter().find(|w| w.link_id == *id).cloned())
            })
        })
    });
    let has_worker = Memo::new(move |_| worker.with(Option::is_some));
    let peer_name = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref()
                .map(|cur| cur.peer_name.clone())
                .unwrap_or_default()
        })
    });
    let live_peer = Memo::new(move |_| {
        link_id_store.with_value(|id| peers.with(|list| list.iter().find(|p| p.id == *id).cloned()))
    });
    let draft = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref()
                .map(|worker| state.with(|s| s.draft_for(worker)))
                .unwrap_or_default()
        })
    });
    let weight_value = Memo::new(move |_| draft.with(|d| d.weight_input.clone()));
    let max_jobs_value = Memo::new(move |_| draft.with(|d| d.max_jobs_input.clone()));
    let draft_enabled = Memo::new(move |_| draft.with(|d| d.enabled));
    let is_dirty =
        Memo::new(move |_| link_id_store.with_value(|id| state.with(|s| s.is_worker_dirty(id))));
    let latest_parity = Memo::new(move |_| {
        link_id_store.with_value(|id| state.with(|s| s.parity_results.get(id).cloned()))
    });
    let enable_allowed = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref()
                .is_some_and(|cur| live_peer.with(|lp| can_enable_worker(cur, lp.as_ref())))
        })
    });
    let parity_allowed = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref()
                .is_some_and(|cur| live_peer.with(|lp| can_run_parity_test(cur, lp.as_ref())))
        })
    });
    let can_save = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref().is_some_and(|cur| {
                live_peer.with(|lp| can_save_worker(cur, draft_enabled.get(), lp.as_ref()))
            })
        })
    });
    let cap_reason = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        worker.with(|w| {
            w.as_ref().and_then(|cur| {
                live_peer.with(|lp| worker_capability_reason(&locale, cur, lp.as_ref()))
            })
        })
    });
    let disabled_reason = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        worker.with(|w| {
            w.as_ref().and_then(|cur| {
                live_peer.with(|lp| worker_control_disabled_reason(&locale, cur, lp.as_ref()))
            })
        })
    });
    let elig_state = Memo::new(move |_| {
        worker.with(|w| {
            w.as_ref()
                .map(|cur| {
                    let (key, tone) = worker_eligibility_presentation(cur);
                    (key, v2_tone(tone))
                })
                .unwrap_or(("Cluster.transcodeEligibilityDisabled", "idle"))
        })
    });
    let version_text = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        worker.with(|w| {
            w.as_ref()
                .map(|cur| {
                    format_ffmpeg_version(
                        &locale,
                        cur.package_version.as_deref(),
                        cur.ffmpeg_version.as_deref(),
                    )
                })
                .unwrap_or_else(|| translate(&locale, "Not reported"))
        })
    });
    let render_node_text = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        worker.with(|w| {
            w.as_ref()
                .and_then(|cur| cur.render_node.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| translate(&locale, "Not reported"))
        })
    });

    let safe_dom = dom_safe_id(&link_id);
    let card_testid = StoredValue::new(format!("transcode-worker-card-{link_id}"));
    let worker_load_testid = StoredValue::new(format!("transcode-worker-load-{link_id}"));
    let worker_hw_decoders_testid =
        StoredValue::new(format!("transcode-worker-hw-decoders-{link_id}"));
    let worker_vulkan_compute_testid =
        StoredValue::new(format!("transcode-worker-vulkan-compute-badge-{link_id}"));
    let worker_vulkan_video_testid =
        StoredValue::new(format!("transcode-worker-vulkan-video-badge-{link_id}"));
    let enable_input_id = StoredValue::new(format!("cluster-transcode-worker-enabled-{safe_dom}"));
    let weight_input_id = StoredValue::new(format!("cluster-transcode-worker-weight-{safe_dom}"));
    let max_jobs_input_id =
        StoredValue::new(format!("cluster-transcode-worker-max-jobs-{safe_dom}"));
    let clean_status_id = StoredValue::new(format!("cluster-transcode-worker-status-{safe_dom}"));
    let disabled_reason_id =
        StoredValue::new(format!("cluster-transcode-worker-reason-{safe_dom}"));
    let last_edited_input_id = StoredValue::new(weight_input_id.get_value());
    let is_saving_worker = Memo::new(move |_| {
        link_id_store.with_value(|id| {
            matches!(
                busy_action.get(),
                TranscodeAction::SaveWorker(ref active) if active == id
            )
        })
    });

    // Keep the `<article>`, inputs, switch, Save button, and `⋯` ActionMenu mounted across
    // 10s polls; volatile telemetry and status copy update inside leaf reactive closures.
    view! {
        <Show when=move || has_worker.get()>
            <article
                data-testid=card_testid.get_value()
                class="af-cluster-worker"
            >
                <div class="af-cluster-worker-head">
                    <h4 class="af-cluster-worker-name">{move || peer_name.get()}</h4>
                    <span
                        class="af-v2-chip af-cluster-chip-inline"
                        data-tone=move || elig_state.get().1
                    >
                        <span class="af-v2-dot" data-tone=move || elig_state.get().1 aria-hidden="true"></span>
                        {move || tt(context, elig_state.get().0)}
                    </span>
                    <span class="af-cluster-worker-meta">
                        <span>
                            {move || {
                                let locale = crate::tabs::l10n::locale(context);
                                worker
                                    .with(|w| {
                                        let current = w.as_ref()?;
                                        let (status_key, _) =
                                            status_presentation(&current.link_state);
                                        let (compat_key, _) =
                                            compatibility_presentation(&current.compatibility);
                                        let (parity_key, _) =
                                            worker_parity_presentation(current);
                                        let grant_key = if current.has_transcode_write_grant {
                                            "Cluster.transcodeGrantWriteBadge"
                                        } else {
                                            "Cluster.transcodeGrantMissingBadge"
                                        };
                                        let mut meta_parts = Vec::new();
                                        if current.link_state != "active" {
                                            meta_parts.push(translate(&locale, status_key));
                                        }
                                        meta_parts.push(translate(&locale, compat_key));
                                        meta_parts.push(translate(&locale, grant_key));
                                        meta_parts.push(translate(&locale, parity_key));
                                        if current.hw_encoders_verified {
                                            meta_parts.push(translate(
                                                &locale,
                                                "Cluster.transcodeHwVerifiedBadge",
                                            ));
                                        }
                                        if let Some(badge_key) = adapt_backend_badge_key(
                                            current.adapt_backend_mode.as_deref(),
                                        ) {
                                            meta_parts.push(translate(&locale, badge_key));
                                        }
                                        Some(meta_parts.join(" · "))
                                    })
                                    .unwrap_or_default()
                            }}
                        </span>
                        {move || {
                            let (show, title) = worker.with(|w| {
                                w.as_ref()
                                    .map(|cur| {
                                        (
                                            cur.vulkan_compute == Some(true),
                                            format_vulkan_compute_tooltip(
                                                cur.vulkan_device.as_deref(),
                                            ),
                                        )
                                    })
                                    .unwrap_or((false, None))
                            });
                            show.then(|| {
                                view! {
                                    <span aria-hidden="true">" · "</span>
                                    <span
                                        data-testid=worker_vulkan_compute_testid.get_value()
                                        title=title
                                    >
                                        {move || tt(context, "Cluster.transcodeVulkanComputeBadge")}
                                    </span>
                                }
                            })
                        }}
                        {move || {
                            let (show, title) = worker.with(|w| {
                                w.as_ref()
                                    .map(|cur| {
                                        (
                                            cur.vulkan_video == Some(true),
                                            format_vulkan_video_tooltip(
                                                &cur.vulkan_video_decode_codecs,
                                                &cur.vulkan_video_encode_codecs,
                                            ),
                                        )
                                    })
                                    .unwrap_or((false, None))
                            });
                            show.then(|| {
                                view! {
                                    <span aria-hidden="true">" · "</span>
                                    <span
                                        data-testid=worker_vulkan_video_testid.get_value()
                                        title=title
                                    >
                                        {move || tt(context, "Cluster.transcodeVulkanVideoBadge")}
                                    </span>
                                }
                            })
                        }}
                    </span>
                    <Show when=move || is_dirty.get()>
                        <span class="af-v2-chip af-cluster-chip-inline" data-tone="warn">
                            {move || tt(context, "Common.unsavedChanges")}
                        </span>
                    </Show>
                    <div class="af-cluster-worker-jobs">
                        <span
                            class="af-v2-meter"
                            // Load is not a health state: accent below capacity, warn when full.
                            data-tone=move || {
                                worker.with(|w| {
                                    w.as_ref()
                                        .filter(|cur| cur.max_jobs > 0 && cur.active_jobs >= cur.max_jobs)
                                        .map(|_| "warn")
                                })
                            }
                            aria-hidden="true"
                        >
                            <i style:width=move || {
                                let pct = worker.with(|w| {
                                    w.as_ref()
                                        .map(|cur| active_jobs_meter_pct(cur.active_jobs, cur.max_jobs))
                                        .unwrap_or(0)
                                });
                                format!("{pct}%")
                            }></i>
                        </span>
                        <span class="af-cluster-worker-jobs-count af-cluster-tabular">
                            {move || {
                                let locale = crate::tabs::l10n::locale(context);
                                worker
                                    .with(|w| {
                                        let cur = w.as_ref()?;
                                        Some(translate_with(
                                            &locale,
                                            "Cluster.transcodeActiveJobsCount",
                                            &[
                                                ("active", &cur.active_jobs.to_string()),
                                                ("max", &cur.max_jobs.to_string()),
                                            ],
                                        ))
                                    })
                                    .unwrap_or_default()
                            }}
                        </span>
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            worker
                                .with(|w| {
                                    let cur = w.as_ref()?;
                                    format_load_summary(
                                        &locale,
                                        cur.cpu_usage_pct,
                                        cur.gpu_usage_pct,
                                        cur.rtt_ms,
                                    )
                                })
                                .map(|load_text| {
                                    view! {
                                        <span
                                            data-testid=worker_load_testid.get_value()
                                            class="af-v2-mono af-cluster-worker-load"
                                        >
                                            {load_text}
                                        </span>
                                    }
                                })
                        }}
                    </div>
                </div>

                {move || {
                    let cap = cap_reason.get()?;
                    let same_as_disabled = disabled_reason.get().as_deref() == Some(cap.as_str());
                    Some(view! {
                        <div
                            id=same_as_disabled.then(|| disabled_reason_id.get_value())
                            role="status"
                            data-testid="transcode-worker-compat-warning"
                            class="af-v2-callout af-cluster-worker-callout"
                            data-tone="warn"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <p class="af-v2-callout-body">{cap}</p>
                        </div>
                    })
                }}

                {move || {
                    let dis = disabled_reason.get()?;
                    if cap_reason.get().as_deref() == Some(dis.as_str()) {
                        return None;
                    }
                    Some(view! {
                        <div
                            id=disabled_reason_id.get_value()
                            role="status"
                            data-testid="transcode-worker-disabled-reason"
                            class="af-v2-callout af-cluster-worker-callout"
                            data-tone="warn"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <p class="af-v2-callout-body">{dis}</p>
                        </div>
                    })
                }}

                {move || {
                    let msg = worker.with(|w| {
                        let cur = w.as_ref()?;
                        cur.ffmpeg_mismatch
                            .then(|| cur.ffmpeg_mismatch_message.clone())
                            .flatten()
                            .filter(|s| !s.trim().is_empty())
                    })?;
                    Some(view! {
                        <div
                            role="status"
                            class="af-v2-callout af-cluster-worker-callout"
                            data-tone="warn"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <p class="af-v2-callout-body">{msg}</p>
                        </div>
                    })
                }}

                {move || {
                    let reason = worker.with(|w| {
                        w.as_ref()?
                            .ineligible_reason
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                    })?;
                    Some(view! {
                        <p role="status" class="af-cluster-worker-note af-cluster-warn-note">
                            <strong>{move || tt(context, "Cluster.transcodeIneligibleReasonLabel")}</strong>
                            ": "
                            {reason}
                        </p>
                    })
                }}

                {move || {
                    let until = worker.with(|w| {
                        w.as_ref()?
                            .unhealthy_until
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                    })?;
                    Some(view! {
                        <p class="af-cluster-worker-note af-cluster-warn-note">
                            <strong>{move || tt(context, "Cluster.transcodeUnhealthyUntilLabel")}</strong>
                            ": "
                            <span class="af-v2-mono">{until}</span>
                        </p>
                    })
                }}

                {move || {
                    let err_msg = worker.with(|w| {
                        let cur = w.as_ref()?;
                        (!cur.parity_ok)
                            .then(|| cur.parity_error.clone())
                            .flatten()
                            .filter(|s| !s.trim().is_empty())
                    })?;
                    Some(view! {
                        <div
                            role="status"
                            class="af-v2-callout af-cluster-worker-callout"
                            data-tone="bad"
                        >
                            <Icon name=IconName::CircleAlert />
                            <p class="af-v2-callout-body">
                                <strong>{move || tt(context, "Cluster.transcodeParityErrorLabel")}</strong>
                                ": "
                                {err_msg}
                            </p>
                        </div>
                    })
                }}

                {move || {
                    latest_parity.get().map(|res| {
                        let loc = crate::tabs::l10n::locale(context);
                        let name = peer_name.get();
                        let text = format_parity_result_banner(&loc, &name, &res);
                        if res.ok {
                            view! {
                                <div
                                    role="status"
                                    data-testid="transcode-parity-result-ok"
                                    class="af-v2-callout af-cluster-worker-callout"
                                    data-tone="ok"
                                >
                                    <Icon name=IconName::Check />
                                    <p class="af-v2-callout-body">{text}</p>
                                </div>
                            }
                            .into_any()
                        } else {
                            view! {
                                <div
                                    role="alert"
                                    data-testid="transcode-parity-result-failed"
                                    class="af-v2-callout af-cluster-worker-callout"
                                    data-tone="bad"
                                >
                                    <Icon name=IconName::CircleAlert />
                                    <p class="af-v2-callout-body">{text}</p>
                                </div>
                            }
                            .into_any()
                        }
                    })
                }}

                <form
                    class="af-cluster-worker-fields"
                    on:submit=move |event| {
                        event.prevent_default();
                        let candidates = vec![
                            last_edited_input_id.get_value(),
                            weight_input_id.get_value(),
                            enable_input_id.get_value(),
                            clean_status_id.get_value(),
                        ];
                        on_save.run((
                            link_id_store.get_value(),
                            peer_name.get_untracked(),
                            candidates,
                        ));
                    }
                >
                    <div class="af-cluster-worker-facts">
                        <div class="af-v2-field">
                            <span class="af-v2-fact-label">
                                {move || tt(context, "Cluster.transcodeColFfmpegVersion")}
                            </span>
                            <span
                                class="af-v2-mono af-cluster-field-val"
                                title=move || version_text.get()
                            >
                                {move || version_text.get()}
                            </span>
                        </div>

                        <div class="af-v2-field">
                            <span class="af-v2-fact-label">
                                {move || tt(context, "Cluster.transcodeColRenderNode")}
                            </span>
                            <span
                                class="af-v2-mono af-cluster-field-val"
                                title=move || render_node_text.get()
                            >
                                {move || render_node_text.get()}
                            </span>
                        </div>

                        <div class="af-v2-field">
                            <span class="af-v2-fact-label">
                                {move || tt(context, "Cluster.transcodeColEncoders")}
                            </span>
                            {move || {
                                let encoders = worker.with(|w| {
                                    w.as_ref().map(|cur| cur.encoders.clone()).unwrap_or_default()
                                });
                                if encoders.is_empty() {
                                    view! {
                                        <span class="af-cluster-faint">
                                            {move || tt(context, "Not reported")}
                                        </span>
                                    }
                                    .into_any()
                                } else {
                                    let title = encoders.join(", ");
                                    view! {
                                        <div class="af-cluster-field-val" title=title>
                                            <div class="af-v2-inline-list af-v2-mono">
                                                {encoders
                                                    .into_iter()
                                                    .map(|encoder| view! { <span>{encoder}</span> })
                                                    .collect_view()}
                                            </div>
                                        </div>
                                    }
                                    .into_any()
                                }
                            }}
                            {move || {
                                let decoders = worker.with(|w| {
                                    w.as_ref()
                                        .map(|cur| cur.hw_decoders.clone())
                                        .filter(|list| !list.is_empty())
                                })?;
                                Some(view! {
                                    <div
                                        data-testid=worker_hw_decoders_testid.get_value()
                                        class="af-cluster-submeta"
                                    >
                                        {move || tt(context, "Cluster.transcodeHwDecodersLabel")}
                                        ":"
                                        <div class="af-v2-inline-list af-v2-mono">
                                            {decoders
                                                .into_iter()
                                                .map(|decoder| view! { <span>{decoder}</span> })
                                                .collect_view()}
                                        </div>
                                    </div>
                                })
                            }}
                        </div>
                    </div>

                    <div class="af-cluster-worker-controls">
                        <div class="af-v2-field af-cluster-num-field af-cluster-worker-num-field">
                            <label for=weight_input_id.get_value()>
                                {move || tt(context, "Cluster.transcodeWorkerWeightLabel")}
                            </label>
                            <input
                                id=weight_input_id.get_value()
                                type="number"
                                min=WORKER_WEIGHT_MIN.to_string()
                                max=WORKER_WEIGHT_MAX.to_string()
                                inputmode="numeric"
                                class="af-v2-input af-cluster-num-input af-cluster-worker-num-input"
                                disabled=move || {
                                    busy_action.get() != TranscodeAction::Idle || !can_save.get()
                                }
                                prop:value=move || weight_value.get()
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    last_edited_input_id.set_value(weight_input_id.get_value());
                                    link_id_store.with_value(|id| {
                                        state.update(|s| {
                                            s.update_worker_draft(id, |d| {
                                                d.weight_input = value;
                                            });
                                        });
                                    });
                                }
                            />
                        </div>

                        <div class="af-v2-field af-cluster-num-field af-cluster-worker-num-field">
                            <label for=max_jobs_input_id.get_value()>
                                {move || tt(context, "Cluster.transcodeWorkerMaxJobsLabel")}
                            </label>
                            <input
                                id=max_jobs_input_id.get_value()
                                type="number"
                                min=WORKER_MAX_JOBS_MIN.to_string()
                                max=WORKER_MAX_JOBS_MAX.to_string()
                                inputmode="numeric"
                                class="af-v2-input af-cluster-num-input af-cluster-worker-num-input"
                                disabled=move || {
                                    busy_action.get() != TranscodeAction::Idle || !can_save.get()
                                }
                                prop:value=move || max_jobs_value.get()
                                on:input=move |event| {
                                    let value = event_target_value(&event);
                                    last_edited_input_id.set_value(max_jobs_input_id.get_value());
                                    link_id_store.with_value(|id| {
                                        state.update(|s| {
                                            s.update_worker_draft(id, |d| {
                                                d.max_jobs_input = value;
                                            });
                                        });
                                    });
                                }
                            />
                        </div>

                        <div class="af-cluster-worker-ctl">
                            <label for=enable_input_id.get_value() class="sr-only">
                                {move || tt(context, "Cluster.transcodeWorkerEnableLabel")}
                            </label>
                            <input
                                id=enable_input_id.get_value()
                                type="checkbox"
                                role="switch"
                                class="af-v2-switch"
                                title=move || disabled_reason.get().unwrap_or_default()
                                aria-checked=move || {
                                    if draft_enabled.get() { "true" } else { "false" }
                                }
                                disabled=move || {
                                    busy_action.get() != TranscodeAction::Idle
                                        || (!enable_allowed.get() && !draft_enabled.get())
                                }
                                prop:checked=move || draft_enabled.get()
                                on:change=move |event| {
                                    let checked = event_target_checked(&event);
                                    last_edited_input_id.set_value(enable_input_id.get_value());
                                    link_id_store.with_value(|id| {
                                        state.update(|s| {
                                            s.update_worker_draft(id, |d| {
                                                d.enabled = checked;
                                            });
                                        });
                                    });
                                }
                            />
                            <Show
                                when=move || is_dirty.get() || is_saving_worker.get()
                                fallback=move || {
                                    view! {
                                        <span
                                            id=clean_status_id.get_value()
                                            role="status"
                                            tabindex="-1"
                                            class="af-cluster-clean-status"
                                        >
                                            {move || tt(context, "Common.upToDate")}
                                        </span>
                                    }
                                }
                            >
                                <button
                                    type="submit"
                                    class="af-v2-btn af-v2-btn--sm"
                                    aria-label=move || {
                                        let name = peer_name.get();
                                        tt_with(
                                            context,
                                            "Cluster.transcodeWorkerSaveAria",
                                            &[("peer", &name)],
                                        )
                                    }
                                    disabled=move || {
                                        busy_action.get() != TranscodeAction::Idle || !can_save.get()
                                    }
                                >
                                    {move || {
                                        if is_saving_worker.get() {
                                            tt(context, "Cluster.transcodeWorkerSaving")
                                        } else {
                                            tt(context, "Cluster.transcodeWorkerSaveAction")
                                        }
                                    }}
                                </button>
                            </Show>
                            <ActionMenu label=Signal::derive(move || {
                                let name = peer_name.get();
                                tt_with(context, "More actions for {name}", &[("name", &name)])
                            })>
                                <button
                                    type="button"
                                    class="af-btn"
                                    title=move || disabled_reason.get().unwrap_or_default()
                                    aria-describedby=move || {
                                        disabled_reason
                                            .with(Option::is_some)
                                            .then(|| disabled_reason_id.get_value())
                                    }
                                    aria-label=move || {
                                        let name = peer_name.get();
                                        tt_with(
                                            context,
                                            "Cluster.transcodeRunParityAria",
                                            &[("peer", &name)],
                                        )
                                    }
                                    disabled=move || {
                                        busy_action.get() != TranscodeAction::Idle
                                            || !parity_allowed.get()
                                    }
                                    on:click=move |_| {
                                        on_run_parity
                                            .run((link_id_store.get_value(), peer_name.get_untracked()));
                                    }
                                >
                                    {move || {
                                        let running = link_id_store.with_value(|id| {
                                            matches!(
                                                busy_action.get(),
                                                TranscodeAction::RunParity(ref active) if active == id
                                            )
                                        });
                                        if running {
                                            tt(context, "Cluster.transcodeRunningParity")
                                        } else {
                                            tt(context, "Cluster.transcodeRunParityAction")
                                        }
                                    }}
                                </button>
                            </ActionMenu>
                        </div>
                    </div>
                </form>
            </article>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn align_action_resolves_local_peer_encoding_and_updates_write_grant_gating() {
        let base_worker = TranscodeWorkerView {
            link_id: "link-1".into(),
            peer_name: "media-2".into(),
            link_state: "active".into(),
            compatibility: "compatible".into(),
            supports_transcode: true,
            has_transcode_write_grant: true,
            has_updates_write_grant: true,
            ffmpeg_mismatch: false,
            align_target: None,
            ..Default::default()
        };
        assert_eq!(resolve_align_action(&base_worker), AlignAction::None);

        // Local server is older -> local package update path.
        let local_older = TranscodeWorkerView {
            ffmpeg_mismatch: true,
            align_target: Some("local".into()),
            has_updates_write_grant: false,
            ..base_worker.clone()
        };
        assert_eq!(
            resolve_align_action(&local_older),
            AlignAction::UpdateLocal {
                path: "/api/v1/admin/packages/jellyfin/update".into(),
            }
        );

        // Peer worker is older and has updates write grant -> percent-encoded proxy path.
        let peer_older = TranscodeWorkerView {
            link_id: "link 1/gpu".into(),
            ffmpeg_mismatch: true,
            align_target: Some("peer".into()),
            has_updates_write_grant: true,
            ..base_worker.clone()
        };
        assert_eq!(
            resolve_align_action(&peer_older),
            AlignAction::UpdatePeer {
                link_id: "link 1/gpu".into(),
                peer_name: "media-2".into(),
                path: "/api/v1/peers/link%201%2Fgpu/admin/packages/jellyfin/update".into(),
            }
        );

        // Peer worker is older WITHOUT updates write or marketplace write grant -> disabled with explicit reason.
        let peer_no_grant = TranscodeWorkerView {
            ffmpeg_mismatch: true,
            align_target: Some("peer".into()),
            has_updates_write_grant: false,
            ..base_worker.clone()
        };
        assert_eq!(
            resolve_align_action(&peer_no_grant),
            AlignAction::DisabledMissingUpdatesGrant {
                peer_name: "media-2".into(),
                reason_key: "Cluster.transcodeAlignRequiresUpdatesGrant",
            }
        );
        assert_eq!(
            translate("en", "Cluster.transcodeAlignRequiresUpdatesGrant"),
            "Requires updates or marketplace write grant on this peer for Jellyfin updates"
        );

        // Peer worker without updates:write is still authorized when peer granted marketplace:write.
        let marketplace_write_peer = PeerLinkView {
            id: "link-1".into(),
            name: "media-2".into(),
            grants: crate::tabs::cluster::peers::LinkGrantsView {
                inbound: None,
                outbound: Some(crate::tabs::cluster::peers::GrantSummaryView {
                    access: crate::tabs::cluster::peers::AccessMapView {
                        marketplace: crate::tabs::cluster::peers::AccessLevel::Write,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
            ..Default::default()
        };
        assert_eq!(
            resolve_align_action_for_peer(&peer_no_grant, Some(&marketplace_write_peer)),
            AlignAction::UpdatePeer {
                link_id: "link-1".into(),
                peer_name: "media-2".into(),
                path: "/api/v1/peers/link-1/admin/packages/jellyfin/update".into(),
            }
        );

        // Read-only marketplace grant is not sufficient for Jellyfin package updates.
        let marketplace_read_peer = PeerLinkView {
            grants: crate::tabs::cluster::peers::LinkGrantsView {
                inbound: None,
                outbound: Some(crate::tabs::cluster::peers::GrantSummaryView {
                    access: crate::tabs::cluster::peers::AccessMapView {
                        marketplace: crate::tabs::cluster::peers::AccessLevel::Read,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
            ..marketplace_write_peer
        };
        assert_eq!(
            resolve_align_action_for_peer(&peer_no_grant, Some(&marketplace_read_peer)),
            AlignAction::DisabledMissingUpdatesGrant {
                peer_name: "media-2".into(),
                reason_key: "Cluster.transcodeAlignRequiresUpdatesGrant",
            }
        );

        // Peer worker is older with grant, but link is down -> disabled cleanly.
        let peer_down = TranscodeWorkerView {
            link_state: "down".into(),
            ffmpeg_mismatch: true,
            align_target: Some("peer".into()),
            has_updates_write_grant: true,
            ..base_worker
        };
        assert_eq!(
            resolve_align_action(&peer_down),
            AlignAction::DisabledLinkUnavailable {
                peer_name: "media-2".into(),
                reason_key: "Cluster.transcodeAlignRequiresActiveLink",
            }
        );
    }

    #[test]
    fn worker_weight_and_max_jobs_validation_enforces_bounds() {
        for valid in ["1", " 1 ", "42", "100"] {
            assert!(parse_worker_weight(valid).is_ok(), "weight={valid:?}");
        }
        for invalid in ["", "0", "101", "-1", "1.5", "abc"] {
            assert_eq!(
                parse_worker_weight(invalid).unwrap_err(),
                "Cluster.transcodeValidationWeightRange",
                "weight={invalid:?}"
            );
        }

        for valid in ["1", "2", " 16 ", "64"] {
            assert!(parse_worker_max_jobs(valid).is_ok(), "max_jobs={valid:?}");
        }
        for invalid in ["", "0", "65", "-2", "2.5", "xyz"] {
            assert_eq!(
                parse_worker_max_jobs(invalid).unwrap_err(),
                "Cluster.transcodeValidationMaxJobsRange",
                "max_jobs={invalid:?}"
            );
        }

        assert_eq!(
            build_update_worker_request("  ", true, "1", "2").unwrap_err(),
            "Cluster.transcodeValidationLinkIdRequired"
        );
        assert_eq!(
            build_parity_test_request("").unwrap_err(),
            "Cluster.transcodeValidationLinkIdRequired"
        );
    }

    #[test]
    fn transcode_section_state_preserves_dirty_drafts_across_polls_and_resets_cleanly() {
        let mut state = TranscodeSectionState::default();
        let initial = TranscodeConfigResponse {
            workers: vec![
                TranscodeWorkerView {
                    link_id: "link-1".into(),
                    peer_name: "media-2".into(),
                    enabled: true,
                    weight: 1,
                    max_jobs: 2,
                    ..Default::default()
                },
                TranscodeWorkerView {
                    link_id: "link-2".into(),
                    peer_name: "gpu-3".into(),
                    enabled: false,
                    weight: 3,
                    max_jobs: 4,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        state.apply_loaded(initial);

        // User edits link-1 weight without saving yet.
        state.update_worker_draft("link-1", |d| {
            d.weight_input = "25".into();
        });
        assert!(state.is_worker_dirty("link-1"));
        assert!(!state.is_worker_dirty("link-2"));

        // Background poll updates link-2 weight on server and delivers a parity_result.
        let poll = TranscodeConfigResponse {
            workers: vec![
                TranscodeWorkerView {
                    link_id: "link-1".into(),
                    peer_name: "media-2".into(),
                    enabled: true,
                    weight: 1,
                    max_jobs: 2,
                    ..Default::default()
                },
                TranscodeWorkerView {
                    link_id: "link-2".into(),
                    peer_name: "gpu-3".into(),
                    enabled: true,
                    weight: 5,
                    max_jobs: 8,
                    ..Default::default()
                },
            ],
            parity_result: Some(ParityTestResultView {
                link_id: "link-1".into(),
                ok: true,
                elapsed_ms: 350,
                error: None,
            }),
            ..Default::default()
        };
        state.apply_loaded(poll);
        assert_eq!(state.drafts["link-1"].weight_input, "25");
        assert!(state.is_worker_dirty("link-1"));
        assert_eq!(state.drafts["link-2"].weight_input, "5");
        assert_eq!(state.drafts["link-2"].max_jobs_input, "8");
        assert_eq!(state.parity_results["link-1"].elapsed_ms, 350);

        // Saving link-1 clears its dirty marker and adopts server values.
        let saved = TranscodeConfigResponse {
            workers: vec![TranscodeWorkerView {
                link_id: "link-1".into(),
                peer_name: "media-2".into(),
                enabled: true,
                weight: 25,
                max_jobs: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        state.apply_worker_saved("link-1", saved);
        assert!(!state.is_worker_dirty("link-1"));
        assert_eq!(state.drafts["link-1"].weight_input, "25");
        assert!(!state.drafts.contains_key("link-2"));

        // Session reset clears all cached config, drafts, and parity feedback.
        state.reset();
        assert!(state.config.is_none());
        assert!(state.drafts.is_empty());
        assert!(state.dirty_workers.is_empty());
        assert!(state.parity_results.is_empty());
    }

    #[test]
    fn dispatch_policy_request_validation_enforces_policies_and_bounds() {
        for policy in VALID_DISPATCH_POLICIES {
            let req = build_update_dispatch_policy_request(policy, "4", "6").unwrap();
            assert_eq!(
                serde_json::to_value(req).unwrap(),
                json!({
                    "dispatch_policy": policy,
                    "local_max_jobs": 4,
                    "local_max_cpu_jobs": 6
                })
            );
        }
        assert_eq!(parse_local_max_jobs(" 1 ").unwrap(), 1);
        assert_eq!(parse_local_max_jobs("64").unwrap(), 64);

        for invalid_policy in ["", "round_robin", "LOCAL_FIRST", "remote"] {
            assert_eq!(
                build_update_dispatch_policy_request(invalid_policy, "2", "2").unwrap_err(),
                "Cluster.transcodeValidationDispatchPolicyInvalid",
                "policy={invalid_policy:?}"
            );
        }
        for invalid_jobs in ["", "0", "65", "-1", "2.5", "abc"] {
            assert_eq!(
                parse_local_max_jobs(invalid_jobs).unwrap_err(),
                "Cluster.transcodeValidationLocalMaxJobsRange",
                "local_max_jobs={invalid_jobs:?}"
            );
            assert_eq!(
                build_update_dispatch_policy_request("balanced", invalid_jobs, "2").unwrap_err(),
                "Cluster.transcodeValidationLocalMaxJobsRange",
                "local_max_jobs={invalid_jobs:?}"
            );
            assert_eq!(
                parse_local_max_cpu_jobs(invalid_jobs).unwrap_err(),
                "Cluster.transcodeValidationLocalMaxCpuJobsRange",
                "local_max_cpu_jobs={invalid_jobs:?}"
            );
            assert_eq!(
                build_update_dispatch_policy_request("balanced", "2", invalid_jobs).unwrap_err(),
                "Cluster.transcodeValidationLocalMaxCpuJobsRange",
                "local_max_cpu_jobs={invalid_jobs:?}"
            );
        }
    }

    #[test]
    fn jellyfin_shim_problem_flags_issue_14_states_only_while_enabled() {
        let mut cfg = TranscodeConfigResponse {
            shim_path: "/usr/lib/aetherflow/transcode/ffmpeg".to_string(),
            jellyfin_dropin_enabled: true,
            jellyfin_running_ffmpeg: Some("/usr/lib/aetherflow/transcode/ffmpeg".to_string()),
            ..TranscodeConfigResponse::default()
        };
        assert_eq!(jellyfin_shim_problem(&cfg), None);

        cfg.jellyfin_running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string());
        assert_eq!(
            jellyfin_shim_problem(&cfg),
            Some(JellyfinShimProblem::OtherFfmpeg(
                "/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string()
            ))
        );

        // Not being able to run the shim is the more urgent problem.
        cfg.shim_access_issue =
            Some("The jellyfin user cannot enter /usr/lib/aetherflow (mode 0700)".to_string());
        assert!(matches!(
            jellyfin_shim_problem(&cfg),
            Some(JellyfinShimProblem::NotRunnable(_))
        ));

        // RestartRequired precedes OtherFfmpeg and falls back to NotRunnable when unrunnable.
        cfg.shim_access_issue = None;
        cfg.jellyfin_restart_required = true;
        assert_eq!(
            jellyfin_shim_problem(&cfg),
            Some(JellyfinShimProblem::RestartRequired(
                "/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string()
            ))
        );

        // EnvNotReadable surfaces on controllers when shim/ffmpeg are healthy.
        cfg.jellyfin_restart_required = false;
        cfg.jellyfin_running_ffmpeg = Some("/usr/lib/aetherflow/transcode/ffmpeg".to_string());
        cfg.transcode_env_access_issue =
            Some("The jellyfin user cannot enter /etc/aetherflow (mode 0750)".to_string());
        assert!(matches!(
            jellyfin_shim_problem(&cfg),
            Some(JellyfinShimProblem::EnvNotReadable(_))
        ));

        // Unknown running path (Jellyfin stopped) is not reported as a mismatch when env is readable.
        cfg.transcode_env_access_issue = None;
        cfg.jellyfin_running_ffmpeg = None;
        assert_eq!(jellyfin_shim_problem(&cfg), None);

        cfg.jellyfin_dropin_enabled = false;
        cfg.jellyfin_running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".to_string());
        assert_eq!(jellyfin_shim_problem(&cfg), None);

        // On worker-only hosts (drop-in disabled, worker enabled), EnvNotReadable still surfaces.
        cfg.worker_service_enabled = true;
        cfg.transcode_env_access_issue = Some(
            "The jellyfin user cannot read /etc/aetherflow-transcode/transcode.env (mode 0600)"
                .to_string(),
        );
        assert!(matches!(
            jellyfin_shim_problem(&cfg),
            Some(JellyfinShimProblem::EnvNotReadable(_))
        ));
        cfg.worker_service_enabled = false;
        cfg.transcode_env_access_issue = None;

        // Older APIs omit the new fields.
        let parsed: TranscodeConfigResponse =
            serde_json::from_str(r#"{"jellyfin_dropin_enabled":true}"#).unwrap();
        assert_eq!(parsed.jellyfin_running_ffmpeg, None);
        assert_eq!(parsed.shim_access_issue, None);
        assert_eq!(parsed.transcode_env_path, None);
        assert_eq!(parsed.transcode_env_access_issue, None);
        assert!(!parsed.jellyfin_restart_required);
    }

    #[test]
    fn compute_strip_summary_counts_split_cpu_gpu_caps_and_excludes_disabled_workers() {
        // "5 of 2 slots" scenario: GPU cap 2, CPU cap 4, 2 GPU + 3 CPU active,
        // no workers -> 5 of 6 slots (active_jobs never exceeds job_slots).
        let local_only = TranscodeConfigResponse {
            enabled: true,
            dispatcher_active: true,
            dispatch_policy: "local_first".to_string(),
            local_max_jobs: 2,
            local_max_cpu_jobs: 4,
            local_active_jobs: 5,
            local_active_gpu_jobs: Some(2),
            local_active_cpu_jobs: Some(3),
            workers: vec![],
            ..TranscodeConfigResponse::default()
        };
        let summary = compute_strip_summary(&local_only);
        assert_eq!(summary.active_jobs, 5);
        assert_eq!(summary.job_slots, 6);
        assert!(summary.active_jobs <= summary.job_slots);

        // Disabled workers' active jobs and max_jobs are both excluded from the strip totals.
        let mut with_disabled_worker = local_only;
        with_disabled_worker.workers.push(TranscodeWorkerView {
            link_id: "w-disabled".to_string(),
            enabled: false,
            eligible: false,
            max_jobs: 4,
            active_jobs: 2,
            ..TranscodeWorkerView::default()
        });
        let summary_disabled = compute_strip_summary(&with_disabled_worker);
        assert_eq!(summary_disabled.active_jobs, 5);
        assert_eq!(summary_disabled.job_slots, 6);
        assert_eq!(summary_disabled.total_workers, 1);
        assert_eq!(summary_disabled.eligible_workers, 0);

        // Multi-app backend where Silo is enabled marks dispatch_enabled in strip summary.
        let silo_only = TranscodeConfigResponse {
            enabled: false,
            dispatcher_active: true,
            apps: vec![
                TranscodeAppStatusView {
                    app: "jellyfin".into(),
                    display_name: "Jellyfin".into(),
                    installed: false,
                    enabled: false,
                    ..Default::default()
                },
                TranscodeAppStatusView {
                    app: "silo".into(),
                    display_name: "Silo".into(),
                    installed: true,
                    enabled: true,
                    shim_active: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(compute_strip_summary(&silo_only).dispatch_enabled);
    }

    #[test]
    fn parses_legacy_payload_without_apps_and_synthesizes_jellyfin_card() {
        let legacy: TranscodeConfigResponse = serde_json::from_value(json!({
            "enabled": true,
            "worker_service_enabled": false,
            "worker_service_active": false,
            "dispatcher_active": true,
            "dispatcher_socket": "/run/aetherflow-transcode/transcode.sock",
            "shim_installed": true,
            "shim_path": "/usr/lib/aetherflow/transcode/ffmpeg",
            "jellyfin_dropin_enabled": true,
            "jellyfin_running_ffmpeg": "/usr/lib/aetherflow/transcode/ffmpeg",
            "jellyfin_restart_required": false,
            "local": {
                "server_name": "atlas",
                "transcoding_temp_path": "/var/cache/jellyfin/transcodes"
            },
            "recent_jobs": [
                {
                    "id": "job-1",
                    "started_at": "2026-12-08T10:00:00Z",
                    "ran_locally": true
                }
            ]
        }))
        .expect("legacy payload should deserialize");

        assert!(legacy.apps.is_empty());
        assert_eq!(legacy.recent_jobs[0].source_app, None);
        assert_eq!(
            format_job_source_app(legacy.recent_jobs[0].source_app.as_deref()),
            None
        );

        let apps = effective_transcode_apps(&legacy);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app, "jellyfin");
        assert_eq!(apps[0].display_name, "Jellyfin");
        assert!(apps[0].installed);
        assert!(apps[0].enabled);
        assert!(apps[0].shim_active);
        assert_eq!(
            apps[0].transcode_dir.as_deref(),
            Some("/var/cache/jellyfin/transcodes")
        );
        assert_eq!(
            apps[0].running_ffmpeg.as_deref(),
            Some("/usr/lib/aetherflow/transcode/ffmpeg")
        );
    }

    #[test]
    fn parses_multi_app_payload_and_source_app_badges() {
        let resp: TranscodeConfigResponse = serde_json::from_value(json!({
            "enabled": true,
            "dispatcher_active": true,
            "shim_installed": true,
            "shim_path": "/usr/lib/aetherflow/transcode/ffmpeg",
            "apps": [
                {
                    "app": "jellyfin",
                    "display_name": "Jellyfin",
                    "installed": true,
                    "enabled": true,
                    "shim_active": true,
                    "transcode_dir": "/var/cache/jellyfin/transcodes",
                    "restart_required": false,
                    "env_access_issue": null,
                    "shim_access_issue": null,
                    "running_ffmpeg": "/usr/lib/aetherflow/transcode/ffmpeg"
                },
                {
                    "app": "silo",
                    "display_name": "Silo",
                    "installed": false,
                    "enabled": false,
                    "shim_active": false,
                    "transcode_dir": null,
                    "restart_required": false,
                    "env_access_issue": null,
                    "shim_access_issue": null,
                    "running_ffmpeg": null
                }
            ],
            "recent_jobs": [
                {
                    "id": "job-jf",
                    "started_at": "2026-12-08T10:00:00Z",
                    "ran_locally": false,
                    "source_app": "jellyfin"
                },
                {
                    "id": "job-silo",
                    "started_at": "2026-12-08T10:05:00Z",
                    "ran_locally": true,
                    "source_app": "silo"
                },
                {
                    "id": "job-future",
                    "started_at": "2026-12-08T10:10:00Z",
                    "ran_locally": true,
                    "source_app": "emby"
                },
                {
                    "id": "job-null",
                    "started_at": "2026-12-08T10:15:00Z",
                    "ran_locally": true,
                    "source_app": null
                }
            ]
        }))
        .expect("multi-app payload should deserialize");

        let apps = effective_transcode_apps(&resp);
        assert_eq!(apps.len(), 2);
        assert!(can_toggle_app(&apps[0]));
        assert!(!can_toggle_app(&apps[1]));
        assert_eq!(
            app_shim_status_presentation(&apps[0]),
            ("Cluster.transcodeAppShimActive", "ok")
        );
        assert_eq!(
            app_shim_status_presentation(&apps[1]),
            ("Cluster.transcodeAppNotInstalled", "idle")
        );

        assert_eq!(
            format_job_source_app(resp.recent_jobs[0].source_app.as_deref()).as_deref(),
            Some("Jellyfin")
        );
        assert_eq!(
            format_job_source_app(resp.recent_jobs[1].source_app.as_deref()).as_deref(),
            Some("Silo")
        );
        assert_eq!(
            format_job_source_app(resp.recent_jobs[2].source_app.as_deref()).as_deref(),
            Some("Emby")
        );
        assert_eq!(
            format_job_source_app(resp.recent_jobs[3].source_app.as_deref()),
            None
        );
    }

    #[test]
    fn toggle_app_request_handles_multi_app_and_legacy_backends() {
        // Multi-app backend toggling Silo sends only `apps.silo.enabled`.
        let silo_req = build_toggle_app_request("silo", true, true);
        assert_eq!(
            serde_json::to_value(&silo_req).unwrap(),
            json!({
                "apps": {
                    "silo": { "enabled": true }
                }
            })
        );

        // Multi-app backend toggling Jellyfin sends both `apps.jellyfin.enabled` and legacy `enabled`.
        let jf_req = build_toggle_app_request("jellyfin", false, true);
        assert_eq!(
            serde_json::to_value(&jf_req).unwrap(),
            json!({
                "enabled": false,
                "apps": {
                    "jellyfin": { "enabled": false }
                }
            })
        );

        // Legacy backend (no `apps` in GET) toggling Jellyfin omits `apps` so `deny_unknown_fields` succeeds.
        let legacy_jf_req = build_toggle_app_request("jellyfin", true, false);
        assert_eq!(
            serde_json::to_value(&legacy_jf_req).unwrap(),
            json!({
                "enabled": true
            })
        );
    }

    #[test]
    fn app_shim_problems_and_worker_env_deduplication_behave_accurately() {
        let shim = "/usr/lib/aetherflow/transcode/ffmpeg";
        let mut silo = TranscodeAppStatusView {
            app: "silo".into(),
            display_name: "Silo".into(),
            installed: true,
            enabled: true,
            shim_active: true,
            running_ffmpeg: Some(shim.into()),
            ..Default::default()
        };
        assert!(app_shim_problems(&silo, shim).is_empty());

        // Shim access + env access + restart required surface together when active.
        silo.shim_active = false;
        silo.shim_access_issue = Some("silo cannot execute shim.".into());
        silo.env_access_issue = Some("silo cannot read transcode.env.".into());
        silo.restart_required = true;
        silo.running_ffmpeg = Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".into());
        let probs = app_shim_problems(&silo, shim);
        assert_eq!(
            probs,
            vec![
                AppShimProblem::NotRunnable("silo cannot execute shim.".into()),
                AppShimProblem::RestartRequired(Some("/usr/lib/jellyfin-ffmpeg/ffmpeg".into())),
                AppShimProblem::EnvNotReadable("silo cannot read transcode.env.".into()),
            ]
        );
        let msg = format_app_shim_problem("en", &silo, &probs[1]);
        assert!(msg.contains("Silo"));
        assert!(msg.contains("af-silo.service"));
        assert!(msg.contains("/usr/lib/jellyfin-ffmpeg/ffmpeg"));

        // Without restart_required, running another ffmpeg produces OtherFfmpeg.
        silo.restart_required = false;
        silo.shim_access_issue = None;
        silo.env_access_issue = None;
        assert_eq!(
            app_shim_problems(&silo, shim),
            vec![AppShimProblem::OtherFfmpeg(
                "/usr/lib/jellyfin-ffmpeg/ffmpeg".into()
            )]
        );

        // Disabled app suppresses access/mismatch warnings, but still flags restart_required.
        silo.enabled = false;
        silo.shim_access_issue = Some("ignored when disabled".into());
        silo.env_access_issue = Some("ignored when disabled".into());
        assert!(app_shim_problems(&silo, shim).is_empty());
        silo.restart_required = true;
        assert_eq!(
            app_shim_problems(&silo, shim),
            vec![AppShimProblem::RestartRequired(Some(
                "/usr/lib/jellyfin-ffmpeg/ffmpeg".into()
            ))]
        );

        // Worker-only env issue surfaces only when no enabled app card already shows an env issue.
        let mut cfg = TranscodeConfigResponse {
            worker_service_enabled: true,
            transcode_env_access_issue: Some("cannot read transcode.env".into()),
            apps: vec![TranscodeAppStatusView {
                app: "silo".into(),
                display_name: "Silo".into(),
                installed: true,
                enabled: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            worker_only_env_access_issue(&cfg).as_deref(),
            Some("cannot read transcode.env")
        );

        cfg.apps[0].enabled = true;
        cfg.apps[0].env_access_issue = Some("silo cannot read transcode.env".into());
        assert_eq!(worker_only_env_access_issue(&cfg), None);
    }
}
