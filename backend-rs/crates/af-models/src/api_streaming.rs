//! JSON bodies of the Streaming page: the live dashboard, provider settings and provider actions.
//! History, usage patterns, imports and backups live in the submodules.
//!
//! `af-api` serializes these types and the WASM frontend deserializes them. The dashboard also
//! reads them from peer servers on other releases (v4.0.0 and later), so responses default missing
//! keys and ignore unknown ones. Types that a request or an archive shares with a response stay
//! strict and are decoded through [`tolerant`] where a response embeds them.

use crate::secret_zeroize::SecretString;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub mod history;
pub mod imports;
pub mod patterns;
pub mod portability;

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

/// JSON has no NaN or infinity: the server writes `null` for them, which reads as the default.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Writes a secret to the wire. The wrapper refuses to serialize itself, so each field opts in.
fn expose_secret<S: Serializer>(secret: &SecretString, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}

/// Decodes a type that rejects unknown keys from a response: keys this build does not know are
/// dropped and missing keys take their default. A known key with the wrong type is still an error.
fn tolerant<T: Default + Serialize + DeserializeOwned>(raw: Value) -> serde_json::Result<T> {
    let Value::Object(raw) = raw else {
        return serde_json::from_value(raw);
    };
    let mut known = serde_json::to_value(T::default())?;
    for (key, value) in raw {
        if let Some(slot) = known.get_mut(&key) {
            *slot = value;
        }
    }
    serde_json::from_value(known)
}

fn tolerant_value<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Serialize + DeserializeOwned,
{
    tolerant(Value::deserialize(deserializer)?).map_err(D::Error::custom)
}

fn tolerant_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Serialize + DeserializeOwned,
{
    Option::<Value>::deserialize(deserializer)?
        .map(tolerant)
        .transpose()
        .map_err(D::Error::custom)
}

fn tolerant_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Serialize + DeserializeOwned,
{
    Vec::<Value>::deserialize(deserializer)?
        .into_iter()
        .map(tolerant)
        .collect::<serde_json::Result<_>>()
        .map_err(D::Error::custom)
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /auth/streaming/dashboard
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct StreamingLibraryCounts {
    pub movies: i32,
    pub series: i32,
    pub episodes: i32,
    pub audio: i32,
    pub collections: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingServerStatus {
    pub provider: String,
    pub name: String,
    pub url: String,
    /// Display form such as `****abcd`; never the key itself.
    pub api_key_masked: String,
    pub configured: bool,
    pub enabled: bool,
    pub status: String,
    pub support_stage: String,
    pub server_id: String,
    pub version: String,
    pub operating_system: String,
    pub last_connected_at: String,
    pub library_counts: StreamingLibraryCounts,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ActiveStreamSession {
    pub session_id: String,
    pub provider: String,
    pub server_name: String,
    pub user_id: String,
    pub user_name: String,
    pub client_name: String,
    pub device_name: String,
    pub device_id: String,
    pub app_version: String,
    pub ip_address: String,
    pub is_lan: bool,
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_id: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub season_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub episode_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub production_year: i32,
    pub has_artwork: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artwork_item_id: String,
    pub state: String,
    pub position_secs: i64,
    pub duration_secs: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub progress_pct: f64,
    pub play_method: String,
    pub container: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_container: String,
    pub video_codec: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_video_codec: String,
    pub video_resolution: String,
    pub video_range: String,
    #[serde(
        deserialize_with = "null_as_default",
        skip_serializing_if = "is_zero_f64"
    )]
    pub video_framerate: f64,
    pub is_video_direct: bool,
    pub audio_codec: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_audio_codec: String,
    pub audio_channels: i32,
    pub audio_layout: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_language: String,
    pub is_audio_direct: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subtitle_codec: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subtitle_language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hw_accel: String,
    pub transcode_reasons: Vec<String>,
    #[serde(
        deserialize_with = "null_as_default",
        skip_serializing_if = "is_zero_f64"
    )]
    pub transcode_progress_pct: f64,
    #[serde(
        deserialize_with = "null_as_default",
        skip_serializing_if = "is_zero_f64"
    )]
    pub transcode_fps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcode_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcode_throttled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffered_secs: Option<i64>,
    pub bitrate_bps: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub bandwidth_mbps: f64,
    pub session_data_bytes: i64,
    pub started_at: String,
    /// `true` when `started_at` is the provider's own start time rather than the time this server
    /// first saw the session.
    pub started_at_observed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub play_session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub media_source_id: String,
    pub supports_media_control: bool,
    pub supports_remote_control: bool,
    pub can_send_message: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supported_commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingLiveSummary {
    pub active_streams: i32,
    pub direct_play_count: i32,
    pub direct_stream_count: i32,
    pub transcode_count: i32,
    pub total_bitrate_bps: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub total_bandwidth_mbps: f64,
    pub active_session_bytes: i64,
    pub lan_streams: i32,
    pub wan_streams: i32,
    /// `None` when the server predates the hardware/software split; count the sessions instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hw_transcode_count: Option<i32>,
    /// `None` when the server predates the hardware/software split; count the sessions instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sw_transcode_count: Option<i32>,
    pub is_demo_mode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamTypeDistribution {
    pub direct_play_count: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub direct_play_pct: f64,
    pub direct_stream_count: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub direct_stream_pct: f64,
    pub transcode_count: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub transcode_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BreakdownEntry {
    pub label: String,
    pub count: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub pct: f64,
    pub watch_time_secs: i64,
    pub data_used_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingTimeSeriesPoint {
    pub date: String,
    pub plays: i32,
    pub watch_time_secs: i64,
    pub data_used_bytes: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub peak_bandwidth_mbps: f64,
    pub direct_play_count: i32,
    pub direct_stream_count: i32,
    pub transcode_count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingUserStat {
    pub user_id: String,
    pub user_name: String,
    pub provider: String,
    pub total_plays: i32,
    pub total_watch_secs: i64,
    pub total_data_bytes: i64,
    pub unique_items: i32,
    pub direct_play_count: i32,
    pub transcode_count: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub avg_completion_pct: f64,
    pub last_device: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingTitleStat {
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_name: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub production_year: i32,
    pub provider: String,
    pub video_resolution: String,
    pub video_codec: String,
    pub total_plays: i32,
    pub unique_viewers: i32,
    pub total_watch_secs: i64,
    pub total_data_bytes: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub avg_completion_pct: f64,
    pub last_watched_at: String,
}

/// Recently sampled playback inside the dashboard. The canonical archive uses
/// [`history::HistoryItem`].
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingHistoryItem {
    pub id: i64,
    pub session_key: String,
    pub provider: String,
    pub server_name: String,
    pub user_name: String,
    pub client_name: String,
    pub device_name: String,
    pub ip_address: String,
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_name: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub season_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub episode_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub production_year: i32,
    pub play_method: String,
    pub container: String,
    pub video_codec: String,
    pub video_resolution: String,
    pub audio_codec: String,
    pub audio_channels: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hw_accel: String,
    pub bitrate_bps: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub bandwidth_mbps: f64,
    pub duration_secs: i64,
    pub watched_secs: i64,
    pub data_used_bytes: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub completion_pct: f64,
    pub started_at: String,
    pub last_seen_at: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingHistoryEstimate {
    pub provenance: String,
    pub records: i64,
    pub reported_watch_time_secs: i64,
    pub undated_records: i64,
    pub time_series: Vec<StreamingTimeSeriesPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingAnalytics {
    pub window_days: i32,
    pub total_plays: i32,
    pub total_watch_time_secs: i64,
    pub total_data_used_bytes: i64,
    pub unique_users: i32,
    pub unique_titles: i32,
    #[serde(deserialize_with = "null_as_default")]
    pub avg_completion_pct: f64,
    #[serde(deserialize_with = "null_as_default")]
    pub peak_bandwidth_mbps: f64,
    pub stream_types: StreamTypeDistribution,
    pub media_type_breakdown: Vec<BreakdownEntry>,
    pub resolution_breakdown: Vec<BreakdownEntry>,
    pub codec_breakdown: Vec<BreakdownEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audio_codec_breakdown: Vec<BreakdownEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub client_breakdown: Vec<BreakdownEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hw_accel_breakdown: Vec<BreakdownEntry>,
    pub time_series_granularity: String,
    pub time_series: Vec<StreamingTimeSeriesPoint>,
    pub top_users: Vec<StreamingUserStat>,
    pub top_titles: Vec<StreamingTitleStat>,
    pub recent_history: Vec<StreamingHistoryItem>,
    pub historical_estimates: Vec<StreamingHistoryEstimate>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingScheduledTask {
    pub id: String,
    pub key: String,
    pub provider: String,
    pub server_name: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_progress_pct: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_execution_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_execution_start: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_execution_end: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingDashboardResponse {
    pub servers: Vec<StreamingServerStatus>,
    pub live_summary: StreamingLiveSummary,
    pub active_sessions: Vec<ActiveStreamSession>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scheduled_tasks: Vec<StreamingScheduledTask>,
    pub analytics: StreamingAnalytics,
    pub updated_at: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Provider settings and actions: /admin/streaming/*
// ─────────────────────────────────────────────────────────────────────────────

/// Body of `PUT /admin/streaming/servers/:provider`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStreamingServerRequest {
    #[serde(default)]
    pub name: String,
    pub url: String,
    /// Empty or masked keeps the saved key.
    #[serde(default, alias = "api_key", serialize_with = "expose_secret")]
    pub api_key: SecretString,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct UpdateStreamingServerResponse {
    pub message: String,
    pub server: Option<StreamingServerStatus>,
}

/// Body of `POST /admin/streaming/servers/test`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct TestStreamingServerRequest {
    pub provider: String,
    pub url: String,
    /// Empty or masked tests the saved key.
    #[serde(serialize_with = "expose_secret")]
    pub api_key: SecretString,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct TestStreamingServerResponse {
    pub ok: bool,
    pub message: String,
    pub server: StreamingServerStatus,
}

/// Result of `POST /admin/streaming/servers/jellyfin/sync`. Its keys are snake_case.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct StreamingSyncResponse {
    pub message: String,
    pub imported: usize,
    pub complete: bool,
    pub has_more: bool,
    pub remaining_sources: usize,
    pub next_offset: Option<usize>,
}

/// Body of `POST /admin/streaming/sessions/:id/command`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionCommandRequest {
    pub command: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionCommandResponse {
    pub message: String,
    /// Sent for Emby sessions only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub session_id: String,
    pub command: String,
}

/// Body of `POST /admin/streaming/tasks/:id/command`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskCommandRequest {
    #[serde(default)]
    pub provider: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ScheduledTaskCommandResponse {
    pub ok: bool,
    pub message: String,
    pub provider: String,
    pub task_id: String,
    pub action: String,
}

/// Body of `POST /admin/streaming/demo`: `clear` or `disable` removes demo data, anything else
/// loads it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct StreamingDemoRequest {
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamingDemoResponse {
    pub message: String,
    pub demo_mode: bool,
    /// Sent when demo data was loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_seeded: Option<usize>,
    /// Sent when demo data was loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predictions_seeded: Option<usize>,
}

#[cfg(test)]
mod tests;
