//! Streaming history backups: `/admin/streaming/portability/*`.
//!
//! The archive types reject unknown keys: the manifest's SHA-256 covers every key, so an archive
//! with keys this build does not know could not be verified. Their field order feeds that digest;
//! do not reorder them.

use super::{expose_secret, tolerant_option, tolerant_value};
use crate::secret_zeroize::SecretString;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RecordCounts {
    pub history: usize,
    pub labels: usize,
    pub session_samples: usize,
    pub bandwidth_samples: usize,
    pub tracking_policies: usize,
}

impl RecordCounts {
    pub fn total(&self) -> Option<usize> {
        self.history
            .checked_add(self.labels)?
            .checked_add(self.session_samples)?
            .checked_add(self.bandwidth_samples)?
            .checked_add(self.tracking_policies)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryRecord {
    pub id: i64,
    pub session_key: String,
    pub provider: String,
    pub server_name: String,
    pub user_id: String,
    pub user_name: String,
    pub client_name: String,
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    pub series_name: String,
    pub series_id: String,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub production_year: Option<i64>,
    pub play_method: String,
    pub container: String,
    pub video_codec: String,
    pub video_resolution: String,
    pub audio_codec: String,
    pub audio_channels: Option<i64>,
    pub subtitle_codec: String,
    pub hw_accel: String,
    pub transcode_reasons: String,
    pub bitrate_bps: Option<i64>,
    pub duration_secs: Option<i64>,
    pub watched_secs: Option<i64>,
    pub data_used_bytes: Option<i64>,
    pub completion_pct: Option<f64>,
    pub started_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub ended_at: Option<String>,
    pub is_active: Option<i64>,
    pub provenance: String,
    pub server_id: String,
    pub source_event_id: Option<String>,
    pub timestamp_certainty: String,
    pub byte_accuracy: String,
    pub policy_status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryLabel {
    pub history_id: i64,
    pub kind: String,
    pub value: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SessionSample {
    pub history_id: i64,
    pub sampled_at: i64,
    pub observed_secs: i64,
    pub playing: bool,
    pub bitrate_bps: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BandwidthSample {
    pub id: i64,
    pub timestamp: Option<String>,
    pub provider: String,
    pub active_streams: Option<i64>,
    pub direct_play_count: Option<i64>,
    pub direct_stream_count: Option<i64>,
    pub transcode_count: Option<i64>,
    pub total_bitrate_bps: Option<i64>,
    pub bytes_delta: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TrackingPolicy {
    pub minimum_watch_secs: i64,
    pub excluded_users: String,
    pub excluded_libraries: String,
    pub reconnect_window_secs: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ArchiveData {
    pub history: Vec<HistoryRecord>,
    pub labels: Vec<HistoryLabel>,
    pub session_samples: Vec<SessionSample>,
    pub bandwidth_samples: Vec<BandwidthSample>,
    pub tracking_policy: TrackingPolicy,
}

impl ArchiveData {
    pub fn counts(&self) -> RecordCounts {
        RecordCounts {
            history: self.history.len(),
            labels: self.labels.len(),
            session_samples: self.session_samples.len(),
            bandwidth_samples: self.bandwidth_samples.len(),
            tracking_policies: 1,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OmittedSamples {
    pub session_samples: usize,
    pub bandwidth_samples: usize,
}

impl OmittedSamples {
    pub fn is_empty(&self) -> bool {
        self.session_samples == 0 && self.bandwidth_samples == 0
    }
}

fn deserialize_present_omitted_samples<'de, D>(
    deserializer: D,
) -> Result<Option<OmittedSamples>, D::Error>
where
    D: Deserializer<'de>,
{
    OmittedSamples::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ArchiveManifest {
    pub format: String,
    pub format_version: u16,
    pub schema_version: u16,
    pub provenance_version: u16,
    pub exported_at: String,
    pub record_counts: RecordCounts,
    #[serde(
        default,
        deserialize_with = "deserialize_present_omitted_samples",
        skip_serializing_if = "Option::is_none"
    )]
    pub omitted_samples: Option<OmittedSamples>,
    pub redacted_fields: Vec<String>,
    pub omitted_tables: Vec<String>,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StreamingArchive {
    pub manifest: ArchiveManifest,
    pub data: ArchiveData,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RestoreMode {
    #[default]
    Merge,
    Replace,
}

/// `A` stays generic so the browser can resend the chosen file as it was read; decoding and
/// re-encoding it could change a number and break the digest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PreviewRequest<A = StreamingArchive> {
    pub mode: RestoreMode,
    pub archive: A,
}

/// See [`PreviewRequest`] for `A`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RestoreRequest<A = StreamingArchive> {
    pub mode: RestoreMode,
    pub archive: A,
    #[serde(serialize_with = "expose_secret")]
    pub approval_token: SecretString,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Conflict {
    pub table: String,
    pub archive_key: String,
    pub existing_key: Option<String>,
    pub reason: String,
    pub action: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlanCounts {
    #[serde(deserialize_with = "tolerant_value")]
    pub insert: RecordCounts,
    #[serde(deserialize_with = "tolerant_value")]
    pub exact_duplicate: RecordCounts,
    #[serde(deserialize_with = "tolerant_value")]
    pub conflict: RecordCounts,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PreviewResponse {
    pub mode: RestoreMode,
    pub archive_sha256: String,
    pub preview_sha256: String,
    pub expires_at: String,
    #[serde(deserialize_with = "tolerant_value")]
    pub archive_counts: RecordCounts,
    #[serde(deserialize_with = "tolerant_value")]
    pub target_counts: RecordCounts,
    pub plan: PlanCounts,
    #[serde(deserialize_with = "tolerant_option")]
    pub replacement_counts: Option<RecordCounts>,
    pub replacement_notice: Option<String>,
    #[serde(
        deserialize_with = "tolerant_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub omitted_samples: Option<OmittedSamples>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_telemetry_notice: Option<String>,
    pub conflicts: Vec<Conflict>,
    #[serde(serialize_with = "expose_secret")]
    pub approval_token: SecretString,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RestoreResponse {
    pub mode: RestoreMode,
    pub archive_sha256: String,
    pub preview_sha256: String,
    pub backup_verified: bool,
    #[serde(deserialize_with = "tolerant_value")]
    pub archive_counts: RecordCounts,
    #[serde(deserialize_with = "tolerant_value")]
    pub resulting_counts: RecordCounts,
    pub plan: PlanCounts,
    #[serde(
        deserialize_with = "tolerant_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub omitted_samples: Option<OmittedSamples>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_telemetry_notice: Option<String>,
    pub conflicts: Vec<Conflict>,
}
