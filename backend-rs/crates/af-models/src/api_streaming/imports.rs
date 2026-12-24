//! Playback-event imports, tracking policy, user links and legacy reconciliation:
//! `/admin/streaming/{import,policy,user-links,reconciliation}/*`.

use super::history::HistoryCounts;
use super::{expose_secret, tolerant_list};
use crate::secret_zeroize::SecretString;
use serde::{Deserialize, Serialize};

// ─────────────────────────────────────────────────────────────────────────────
// Playback-event imports
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportStatusQuery {
    pub provider: String,
    pub server_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportCheckpointRecord {
    pub provider: String,
    pub server_id: String,
    pub source: String,
    pub checkpoint: String,
    pub imported: i64,
    pub last_error: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpstreamEventCapability {
    pub provider: String,
    pub server_id: String,
    pub real_event_import_supported: bool,
    pub json_batch_import_supported: bool,
    pub upstream_direct_fetch_available: bool,
    pub upstream_endpoint_classification: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportStatusResponse {
    pub max_batch_events: usize,
    pub checkpoints: Vec<ImportCheckpointRecord>,
    pub capabilities: Vec<UpstreamEventCapability>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UpstreamProbeRequest {
    pub provider: String,
    pub server_id: String,
    /// Optional upstream endpoint path or plugin identifier inspected by the caller
    /// (e.g. `"/Users/{id}/Items"`, `"/System/ActivityLog/Entries"`,
    /// `"/user_usage_stats/submit_custom_query"`).
    #[serde(default)]
    pub endpoint_path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportLabelInput {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// One playback event of an import batch. Fields without a value are left out, so the browser sends
/// and previews only what the source file recorded.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportedEventInput {
    /// Stable event ID from the upstream event source (`source_event_id`).
    pub source_event_id: String,
    pub user_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_name: String,
    pub item_id: String,
    pub item_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production_year: Option<i64>,
    /// RFC3339 or SQL UTC (`YYYY-MM-DD HH:MM:SS`) playback start timestamp.
    pub started_at: String,
    /// Optional RFC3339 or SQL UTC playback end timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// Confirmed watched duration in seconds (`>= 0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watched_secs: Option<i64>,
    /// Media runtime duration in seconds (`> 0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<i64>,
    /// Delivery method (`DirectPlay`, `DirectStream`, `Transcode`), or `None` if unrecorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hw_accel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_bps: Option<i64>,
    /// Optional estimated bytes. If omitted, `byte_accuracy` is stored as `'unrecorded'`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_bytes: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<ImportLabelInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportEventsBatchRequest {
    pub provider: String,
    pub server_id: String,
    #[serde(default)]
    pub server_name: Option<String>,
    pub source: String,
    /// Opaque resumable checkpoint token/cursor for `(provider, server_id, source)`.
    pub checkpoint: String,
    #[serde(default)]
    pub expected_checkpoint: Option<String>,
    pub events: Vec<ImportedEventInput>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NativeExportImportRequest {
    pub provider: String,
    pub server_id: String,
    #[serde(default)]
    pub server_name: Option<String>,
    pub source: String,
    pub checkpoint: String,
    #[serde(default)]
    pub expected_checkpoint: Option<String>,
    /// `"json"` or `"csv"`.
    pub format: String,
    /// Raw JSON export payload (`MediaContainer.Metadata` or array) or CSV text string.
    pub payload: serde_json::Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportEventOutcome {
    pub source_event_id: String,
    pub history_id: i64,
    /// `"inserted"`, `"deduplicated_retry"`, `"duplicate_observed_overlap"`, or `"ambiguous_overlap"`.
    pub disposition: String,
    pub policy_status: String,
    pub matched_observed_ids: Vec<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportEventsBatchResponse {
    pub provider: String,
    pub server_id: String,
    pub source: String,
    pub checkpoint: String,
    pub batch_size: usize,
    pub inserted_included: usize,
    pub deduplicated_retries: usize,
    pub confirmed_overlap_duplicates: usize,
    pub ambiguous_overlaps: usize,
    pub cumulative_imported: i64,
    pub revision: i64,
    pub outcomes: Vec<ImportEventOutcome>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Tracking policy and user links
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PolicyScopeTarget {
    pub provider: String,
    pub server_id: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PolicyScopeSemantics {
    pub minimum_watch_secs_effect: String,
    pub excluded_users_effect: String,
    pub excluded_libraries_effect: String,
    pub reconnect_window_secs_effect: String,
    pub raw_evidence_preserved: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackingPolicyResponse {
    pub minimum_watch_secs: i64,
    pub reconnect_window_secs: i64,
    #[serde(deserialize_with = "tolerant_list")]
    pub excluded_users: Vec<PolicyScopeTarget>,
    #[serde(deserialize_with = "tolerant_list")]
    pub excluded_libraries: Vec<PolicyScopeTarget>,
    pub policy_revision: i64,
    pub history_revision: i64,
    pub semantics: PolicyScopeSemantics,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UpdateTrackingPolicyRequest {
    pub minimum_watch_secs: i64,
    pub reconnect_window_secs: i64,
    #[serde(default)]
    pub excluded_users: Vec<PolicyScopeTarget>,
    #[serde(default)]
    pub excluded_libraries: Vec<PolicyScopeTarget>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingUserLinkRecord {
    pub af_user_id: i64,
    pub af_username: Option<String>,
    pub provider: String,
    pub server_id: String,
    pub provider_user_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UpsertStreamingUserLinkRequest {
    pub af_user_id: i64,
    pub provider: String,
    pub server_id: String,
    pub provider_user_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeleteStreamingUserLinkRequest {
    pub af_user_id: i64,
    pub provider: String,
    pub server_id: String,
    pub provider_user_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingUserLinksResponse {
    pub links: Vec<StreamingUserLinkRecord>,
    pub history_revision: i64,
    pub identity_semantics: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Legacy reconciliation
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ReconciliationPreviewRequest {
    /// Optional subset of row IDs to inspect; if empty, inspects all candidate legacy rows.
    pub candidate_ids: Vec<i64>,
    /// Maximum candidate rows to include in a single preview (1..=1000, default 500).
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReconciliationRowState {
    pub id: i64,
    pub session_key: String,
    pub provider: String,
    pub server_id: String,
    pub source_event_id: Option<String>,
    pub user_id: String,
    pub user_name: String,
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    pub play_method: String,
    pub client_name: String,
    pub device_name: String,
    pub device_id: String,
    pub ip_address: String,
    pub duration_secs: i64,
    pub watched_secs: i64,
    pub data_used_bytes: i64,
    pub bitrate_bps: i64,
    pub started_at: String,
    pub last_seen_at: String,
    pub ended_at: Option<String>,
    pub provenance: String,
    pub timestamp_certainty: String,
    pub byte_accuracy: String,
    pub policy_status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReconciliationFieldChange {
    pub field: String,
    pub before: String,
    pub after: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReconciliationRowChange {
    pub id: i64,
    pub session_key: String,
    pub classification: String,
    pub row_fingerprint: String,
    pub before: ReconciliationRowState,
    pub after: ReconciliationRowState,
    pub changes: Vec<ReconciliationFieldChange>,
}

/// Applying a preview needs its hash and token, so a preview without them fails to decode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconciliationPreviewResponse {
    pub preview_hash: String,
    #[serde(serialize_with = "expose_secret")]
    pub approval_token: SecretString,
    #[serde(default)]
    pub actor_id: i64,
    #[serde(default)]
    pub history_revision: i64,
    #[serde(default)]
    pub issued_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub total_affected_rows: usize,
    #[serde(default)]
    pub counts_before: HistoryCounts,
    #[serde(default)]
    pub counts_after: HistoryCounts,
    #[serde(default)]
    pub affected_rows: Vec<ReconciliationRowChange>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReconciliationApplyRequest {
    pub preview_hash: String,
    #[serde(serialize_with = "expose_secret")]
    pub approval_token: SecretString,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReconciliationApplyResponse {
    pub audit_id: i64,
    pub preview_hash: String,
    pub applied_rows: usize,
    pub backup_path: Option<String>,
    pub history_revision: i64,
    pub counts_before: HistoryCounts,
    pub counts_after: HistoryCounts,
    pub created_at: String,
}
