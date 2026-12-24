//! Usage patterns: `GET /auth/streaming/{activity,concurrency,patterns}` and the drill-downs by
//! user, client, item, library and genre.

use super::null_as_default;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HourlyActivity {
    pub hour: u8,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WeekdayActivity {
    pub weekday: u8,
    pub weekday_name: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActivityTimeseriesBucket {
    pub bucket_start: String,
    pub bucket_end: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActivityReport {
    pub timezone: String,
    pub window: String,
    pub from: Option<String>,
    pub until: Option<String>,
    pub total_confirmed_plays: i64,
    pub total_watch_time_secs: i64,
    pub total_estimated_bytes: i64,
    pub undated_records: i64,
    pub hourly_breakdown: Vec<HourlyActivity>,
    pub weekday_breakdown: Vec<WeekdayActivity>,
    pub timeseries: Vec<ActivityTimeseriesBucket>,
    pub dst_transitions_observed: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyBucketStatus {
    Available,
    NoActivity,
    Gap,
    RetentionExpired,
    /// A status this build does not know, from a newer server.
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConcurrencyBucket {
    pub bucket_start: String,
    pub bucket_end: String,
    pub peak_concurrency: Option<i64>,
    pub avg_concurrency: Option<f64>,
    pub peak_bitrate_bps: Option<i64>,
    pub sample_count: i64,
    pub status: ConcurrencyBucketStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConcurrencyReport {
    pub window: String,
    pub from: Option<String>,
    pub until: Option<String>,
    pub timezone: String,
    pub retention_days: i32,
    pub retention_cutoff: String,
    pub retention_limited: bool,
    pub peak_concurrency: Option<i64>,
    pub peak_concurrency_at: Option<String>,
    pub avg_concurrency: Option<f64>,
    pub peak_bitrate_bps: Option<i64>,
    pub total_samples_analyzed: i64,
    pub buckets: Vec<ConcurrencyBucket>,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PatternsSummaryReport {
    pub activity: ActivityReport,
    pub concurrency: ConcurrencyReport,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UserDrilldownItem {
    pub provider: String,
    pub server_id: String,
    pub user_id: String,
    pub user_name: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    pub distinct_items: i64,
    pub last_played_at: Option<String>,
    pub direct_play_count: i64,
    pub direct_stream_count: i64,
    pub transcode_count: i64,
    pub unknown_method_count: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ClientDrilldownItem {
    pub client_name: String,
    pub device_name: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    pub distinct_users: i64,
    pub direct_play_count: i64,
    pub direct_stream_count: i64,
    pub transcode_count: i64,
    pub unknown_method_count: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ItemDrilldownItem {
    pub provider: String,
    pub server_id: String,
    pub item_id: String,
    pub item_name: String,
    pub item_type: Option<String>,
    pub series_name: Option<String>,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    pub distinct_viewers: i64,
    pub last_played_at: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LibraryDrilldownItem {
    pub provider: String,
    pub server_id: String,
    pub library_id: String,
    pub library_name: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    pub distinct_viewers: i64,
    pub distinct_items: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GenreDrilldownItem {
    pub genre: String,
    pub play_count: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
    pub distinct_viewers: i64,
    pub distinct_items: i64,
    #[serde(deserialize_with = "null_as_default")]
    pub percentage_of_plays: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LabelMetrics {
    pub cohort_distinct_plays: i64,
    pub sum_of_label_plays: i64,
    pub is_overlapping: bool,
    pub unlabeled_plays: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DrilldownReport {
    pub cohort_distinct_plays: i64,
    pub cohort_total_watch_time_secs: i64,
    pub cohort_total_estimated_bytes: i64,
    pub cohort_distinct_users: i64,
    pub cohort_distinct_items: i64,
    pub users: Vec<UserDrilldownItem>,
    pub clients: Vec<ClientDrilldownItem>,
    pub items: Vec<ItemDrilldownItem>,
    pub libraries: Vec<LibraryDrilldownItem>,
    pub library_metrics: LabelMetrics,
    pub genres: Vec<GenreDrilldownItem>,
    pub genre_metrics: LabelMetrics,
}

/// `GET /auth/streaming/drilldown/libraries`
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryDrilldownResponse {
    pub libraries: Vec<LibraryDrilldownItem>,
    pub metrics: LabelMetrics,
}

/// `GET /auth/streaming/drilldown/genres`
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenreDrilldownResponse {
    pub genres: Vec<GenreDrilldownItem>,
    pub metrics: LabelMetrics,
}
