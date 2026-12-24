//! Canonical playback history: `GET /auth/streaming/history`. The format is specified in
//! `docs/streaming-history-contract.md`.

use super::tolerant_value;
use serde::{Deserialize, Serialize};

/// Filters of the history, activity, concurrency and drill-down endpoints. Unknown filters are
/// rejected so a misspelled one cannot widen the result.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct HistoryQuery {
    pub window: String,
    pub from: String,
    pub until: String,
    pub timezone: String,
    pub provider: String,
    pub server_id: String,
    pub user_id: String,
    pub client: String,
    pub device: String,
    pub item_id: String,
    pub library_id: String,
    pub genre: String,
    pub media_type: String,
    pub play_method: String,
    pub provenance: String,
    pub search: String,
    pub sort: String,
    pub page_size: usize,
    pub include_excluded: bool,
    #[serde(skip_serializing)]
    pub cursor: Option<String>,
    #[serde(skip_serializing)]
    pub snapshot: Option<String>,
}

impl Default for HistoryQuery {
    fn default() -> Self {
        Self {
            window: "all".into(),
            from: String::new(),
            until: String::new(),
            timezone: "UTC".into(),
            provider: "all".into(),
            server_id: String::new(),
            user_id: String::new(),
            client: String::new(),
            device: String::new(),
            item_id: String::new(),
            library_id: String::new(),
            genre: String::new(),
            media_type: "all".into(),
            play_method: "all".into(),
            provenance: "all".into(),
            search: String::new(),
            sort: "startedDesc".into(),
            page_size: 50,
            include_excluded: false,
            cursor: None,
            snapshot: None,
        }
    }
}

/// Totals before pagination.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistoryCounts {
    pub available_records: i64,
    pub matching_records: i64,
    pub undated_records: i64,
    pub confirmed_plays: i64,
    pub item_summaries: i64,
    pub legacy_records: i64,
    pub watch_time_secs: i64,
    pub estimated_bytes: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: i64,
    pub provider: String,
    pub server_id: String,
    pub source_event_id: Option<String>,
    pub provenance: String,
    pub timestamp_certainty: String,
    pub byte_accuracy: String,
    pub user_id: String,
    pub user_name: String,
    pub client_name: Option<String>,
    pub device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    pub item_id: String,
    pub item_name: String,
    pub item_type: Option<String>,
    pub series_name: Option<String>,
    pub play_method: Option<String>,
    pub watched_secs: Option<i64>,
    pub duration_secs: Option<i64>,
    pub estimated_bytes: Option<i64>,
    pub started_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub ended_at: Option<String>,
    pub is_active: bool,
    pub included: bool,
    pub policy_status: String,
    pub library_ids: Vec<String>,
    pub genres: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistoryScope {
    pub snapshot_token: String,
    pub watermark: i64,
    pub revision: i64,
    pub as_of: String,
    pub expires_at: String,
    pub timezone: String,
    pub permission_scope: String,
    pub sample_retention_days: i32,
    pub date_semantics: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistoryPage {
    pub schema_version: u8,
    /// The filters the server applied.
    #[serde(deserialize_with = "tolerant_value")]
    pub query: HistoryQuery,
    pub scope: HistoryScope,
    pub counts: HistoryCounts,
    pub items: Vec<HistoryItem>,
    pub next_cursor: Option<String>,
}
