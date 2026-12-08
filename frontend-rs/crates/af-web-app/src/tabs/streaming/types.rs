//! Version-tolerant wire records. Unknown metadata survives details and exports.
use crate::tabs::contracts::{
    lenient_boolean, nullable, number, optional_boolean, string, string_list,
    StreamingSummaryContract,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

fn non_negative_count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(crate::tabs::contracts::integer_opt(deserializer)?
        .unwrap_or(0)
        .max(0) as u64)
}

/// UI-facing projection of [`LibraryCounts`] excluding volatile flattened `extra` keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::tabs::streaming) struct LibraryCountsView {
    pub movies: u64,
    pub series: u64,
    pub episodes: u64,
    pub audio: u64,
    pub collections: u64,
}

impl LibraryCountsView {
    /// Ordered `(catalog_key, data_key, count)` rows for the library overview grid.
    /// Always shows Movies, Series, and Episodes; includes Collections when present
    /// and Audio when present or when Collections is zero.
    pub fn metric_entries(&self) -> Vec<(&'static str, &'static str, u64)> {
        let mut entries = vec![
            ("Movies", "movies", self.movies),
            ("Series", "series", self.series),
            ("Episodes", "episodes", self.episodes),
        ];
        if self.collections > 0 {
            entries.push(("Collections", "collections", self.collections));
        }
        if self.audio > 0 || self.collections == 0 {
            entries.push(("Audio", "audio", self.audio));
        }
        entries
    }

    pub fn to_library_counts(&self) -> LibraryCounts {
        LibraryCounts {
            movies: self.movies,
            series: self.series,
            episodes: self.episodes,
            audio: self.audio,
            collections: self.collections,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct LibraryCounts {
    #[serde(deserialize_with = "non_negative_count")]
    pub movies: u64,
    #[serde(deserialize_with = "non_negative_count")]
    pub series: u64,
    #[serde(deserialize_with = "non_negative_count")]
    pub episodes: u64,
    #[serde(deserialize_with = "non_negative_count")]
    pub audio: u64,
    #[serde(deserialize_with = "non_negative_count")]
    pub collections: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl LibraryCounts {
    pub fn ui_projection(&self) -> LibraryCountsView {
        LibraryCountsView {
            movies: self.movies,
            series: self.series,
            episodes: self.episodes,
            audio: self.audio,
            collections: self.collections,
        }
    }
}

/// Returns `(thousands_separator, decimal_separator)` for a supported locale code.
fn locale_number_separators(locale: &str) -> (&'static str, &'static str) {
    match locale {
        "de" | "dk" | "es" => (".", ","),
        "fr" => ("\u{202f}", ","),
        _ => (",", "."),
    }
}

pub(in crate::tabs::streaming) fn format_library_count(value: u64, locale: &str) -> String {
    let (sep, _) = locale_number_separators(locale);
    let digits = value.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + ((len - 1) / 3) * sep.len());
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push_str(sep);
        }
        out.push(ch);
    }
    out
}

pub(in crate::tabs::streaming) fn format_locale_decimal(
    value: f64,
    decimals: usize,
    locale: &str,
) -> String {
    let safe = if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    };
    let formatted = format!("{safe:.decimals$}");
    let (_, decimal_sep) = locale_number_separators(locale);
    match formatted.split_once('.') {
        Some((int_part, frac_part)) => {
            let grouped = int_part
                .parse::<u64>()
                .map(|n| format_library_count(n, locale))
                .unwrap_or_else(|_| int_part.to_string());
            format!("{grouped}{decimal_sep}{frac_part}")
        }
        None => formatted
            .parse::<u64>()
            .map(|n| format_library_count(n, locale))
            .unwrap_or(formatted),
    }
}

// One provider-status API: these free functions over the raw `status` token are the only
// status helpers. Both `ProviderStatus` and `ProviderStatusView` callers pass `&x.status`, so
// the two layers can never disagree. Tokens compare case-insensitively (backends and fixtures
// send both `connected` and `Connected`), and surrounding whitespace is ignored.

/// Catalog keys for the known backend status tokens (lower-case, `_` or space separated).
const PROVIDER_STATUS_KEYS: &[(&str, &str)] = &[
    ("coming_soon", "Coming soon"),
    ("coming soon", "Coming soon"),
    ("unconfigured", "Unconfigured"),
    ("configured", "Configured"),
    ("connected", "Connected"),
    ("degraded", "Degraded"),
    ("offline", "Offline"),
    ("unreachable", "Unreachable"),
    ("unavailable", "Unavailable"),
    ("disconnected", "Disconnected"),
    ("failed", "Failed"),
    ("error", "Error"),
    ("disabled", "Disabled"),
];

/// Statuses that mean the provider connection is broken or degraded.
const PROVIDER_ISSUE_STATUSES: &[&str] = &[
    "degraded",
    "offline",
    "unreachable",
    "unavailable",
    "disconnected",
    "failed",
    "error",
];

fn provider_status_is(status: &str, tokens: &[&str]) -> bool {
    let status = status.trim();
    tokens
        .iter()
        .any(|token| status.eq_ignore_ascii_case(token))
}

/// Catalog key for a provider status token. Unknown tokens pass through unchanged and an
/// empty status reads "Unrecorded".
pub(in crate::tabs::streaming) fn provider_status_key(status: &str) -> &str {
    let trimmed = status.trim();
    if trimmed.is_empty() {
        return "Unrecorded";
    }
    PROVIDER_STATUS_KEYS
        .iter()
        .find(|(token, _)| trimmed.eq_ignore_ascii_case(token))
        .map_or(status, |(_, key)| key)
}

/// Badge tone for the provider state: green while it works, amber when a
/// person has to act, rose when it is broken, grey for a plain fact.
pub(in crate::tabs::streaming) fn provider_status_tone(status: &str) -> &'static str {
    if provider_status_is(status, &["connected"]) {
        "success"
    } else if provider_status_is(status, &["degraded", "unconfigured"]) {
        "warning"
    } else if provider_status_is(
        status,
        &[
            "offline",
            "unreachable",
            "unavailable",
            "disconnected",
            "failed",
            "error",
        ],
    ) {
        "danger"
    } else {
        "muted"
    }
}

/// The connection problem to surface for a provider, if any: the status's catalog key for a
/// broken or degraded status, otherwise a non-blank reported error message.
pub(in crate::tabs::streaming) fn provider_connection_issue<'a>(
    status: &'a str,
    error_message: Option<&'a str>,
) -> Option<&'a str> {
    if provider_status_is(status, PROVIDER_ISSUE_STATUSES) {
        Some(provider_status_key(status))
    } else {
        error_message.filter(|message| !message.trim().is_empty())
    }
}

/// UI-facing projection of [`ProviderStatus`] excluding volatile flattened `extra`
/// fields (such as `lastConnectedAt`, refreshed on every backend telemetry probe).
///
/// # Why there are two layers
///
/// - `mod.rs` memoises the dashboard's servers as `Vec<ProviderStatusView>`, so a poll
///   that only changes volatile `extra` keys does not notify, and the Live panels
///   don't re-render every 5s.
/// - The Live, History and Administration children still receive
///   `Signal<Vec<ProviderStatus>>`, rebuilt from that memo with [`Self::to_provider_status`]
///   (an empty `extra`). `ProviderStatus` is the type their callbacks hand back:
///   "Connection & identity" passes the selected server to the connections modal, and
///   the admin and imports forms use the same type.
/// - Components that key or compare provider rows re-project with
///   [`ProviderStatus::ui_projection`]. That is cheap, because the list only changes
///   when a rendered field changes.
///
/// Passing the `ProviderStatusView` signal straight to every child would mean changing
/// the props of eleven components owned by three builders. Round 4 (A1.2) kept the
/// current shape, because that change was too risky that late. Status helpers are
/// shared by both layers: the free functions [`provider_status_key`],
/// [`provider_status_tone`] and [`provider_connection_issue`] take `&x.status`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::tabs::streaming) struct ProviderStatusView {
    pub provider: String,
    pub name: String,
    pub status: String,
    pub server_id: String,
    pub version: String,
    pub url: String,
    pub enabled: Option<bool>,
    pub library_counts: Option<LibraryCountsView>,
    pub error_message: Option<String>,
}

impl ProviderStatusView {
    pub fn to_provider_status(&self) -> ProviderStatus {
        ProviderStatus {
            provider: self.provider.clone(),
            name: self.name.clone(),
            status: self.status.clone(),
            server_id: self.server_id.clone(),
            version: self.version.clone(),
            url: self.url.clone(),
            enabled: self.enabled,
            library_counts: self
                .library_counts
                .as_ref()
                .map(LibraryCountsView::to_library_counts),
            error_message: self.error_message.clone(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ProviderStatus {
    pub provider: String,
    pub name: String,
    pub status: String,
    #[serde(deserialize_with = "string")]
    pub server_id: String,
    #[serde(deserialize_with = "string")]
    pub version: String,
    pub url: String,
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_counts: Option<LibraryCounts>,
    pub error_message: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
impl ProviderStatus {
    pub fn ui_projection(&self) -> ProviderStatusView {
        ProviderStatusView {
            provider: self.provider.clone(),
            name: self.name.clone(),
            status: self.status.clone(),
            server_id: self.server_id.clone(),
            version: self.version.clone(),
            url: self.url.clone(),
            enabled: self.enabled,
            library_counts: self
                .library_counts
                .as_ref()
                .map(LibraryCounts::ui_projection),
            error_message: self.error_message.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct PlaybackSession {
    pub provider: String,
    pub session_id: String,
    #[serde(deserialize_with = "string")]
    pub server_id: String,
    pub server_name: String,
    #[serde(deserialize_with = "string")]
    pub user_id: String,
    pub user_name: String,
    #[serde(deserialize_with = "string")]
    pub client_name: String,
    #[serde(deserialize_with = "string")]
    pub device_name: String,
    #[serde(deserialize_with = "string")]
    pub device_id: String,
    #[serde(deserialize_with = "string")]
    pub app_version: String,
    #[serde(deserialize_with = "string")]
    pub ip_address: String,
    #[serde(
        deserialize_with = "optional_boolean",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_lan: Option<bool>,
    pub item_name: String,
    #[serde(deserialize_with = "string")]
    pub item_type: String,
    #[serde(deserialize_with = "lenient_boolean")]
    pub has_artwork: bool,
    #[serde(deserialize_with = "string")]
    pub artwork_item_id: String,
    #[serde(deserialize_with = "string")]
    pub series_name: String,
    #[serde(deserialize_with = "string")]
    pub season_number: String,
    #[serde(deserialize_with = "string")]
    pub episode_number: String,
    #[serde(deserialize_with = "string")]
    pub production_year: String,
    #[serde(deserialize_with = "string")]
    pub play_method: String,
    pub state: String,
    #[serde(deserialize_with = "number")]
    pub progress_pct: Option<f64>,
    #[serde(deserialize_with = "number")]
    pub position_secs: Option<f64>,
    #[serde(deserialize_with = "number")]
    pub duration_secs: Option<f64>,
    #[serde(deserialize_with = "string")]
    pub container: String,
    #[serde(deserialize_with = "string")]
    pub target_container: String,
    #[serde(deserialize_with = "string")]
    pub video_resolution: String,
    #[serde(deserialize_with = "string")]
    pub video_codec: String,
    #[serde(deserialize_with = "string")]
    pub target_video_codec: String,
    #[serde(deserialize_with = "string")]
    pub video_range: String,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub video_framerate: Option<f64>,
    #[serde(
        deserialize_with = "optional_boolean",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_video_direct: Option<bool>,
    #[serde(deserialize_with = "string")]
    pub audio_codec: String,
    #[serde(deserialize_with = "string")]
    pub target_audio_codec: String,
    #[serde(deserialize_with = "string")]
    pub audio_channels: String,
    #[serde(deserialize_with = "string")]
    pub audio_layout: String,
    #[serde(deserialize_with = "string")]
    pub audio_language: String,
    #[serde(
        deserialize_with = "optional_boolean",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_audio_direct: Option<bool>,
    #[serde(deserialize_with = "string")]
    pub subtitle_codec: String,
    #[serde(deserialize_with = "string")]
    pub subtitle_language: String,
    #[serde(deserialize_with = "string")]
    pub hw_accel: String,
    #[serde(
        deserialize_with = "string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub transcode_reasons: Vec<String>,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub transcode_progress_pct: Option<f64>,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub transcode_fps: Option<f64>,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub transcode_speed: Option<f64>,
    #[serde(
        deserialize_with = "optional_boolean",
        skip_serializing_if = "Option::is_none"
    )]
    pub transcode_throttled: Option<bool>,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub buffered_secs: Option<f64>,
    #[serde(deserialize_with = "string")]
    pub bandwidth_mbps: String,
    #[serde(deserialize_with = "string")]
    pub bitrate_bps: String,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub session_data_bytes: Option<f64>,
    #[serde(deserialize_with = "string")]
    pub started_at: String,
    #[serde(deserialize_with = "lenient_boolean")]
    pub started_at_observed: bool,
    #[serde(deserialize_with = "lenient_boolean")]
    pub supports_media_control: bool,
    #[serde(deserialize_with = "lenient_boolean")]
    pub can_send_message: bool,
    #[serde(
        deserialize_with = "string_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub supported_commands: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
impl PlaybackSession {
    pub fn controllable(&self) -> bool {
        self.provider == "jellyfin" && self.supports_media_control && !self.session_id.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ScheduledTask {
    pub id: String,
    #[serde(deserialize_with = "string")]
    pub key: String,
    pub provider: String,
    #[serde(deserialize_with = "string")]
    pub server_name: String,
    pub name: String,
    #[serde(deserialize_with = "string")]
    pub category: String,
    #[serde(deserialize_with = "string")]
    pub description: String,
    pub state: String,
    #[serde(deserialize_with = "number", skip_serializing_if = "Option::is_none")]
    pub current_progress_pct: Option<f64>,
    #[serde(deserialize_with = "string")]
    pub last_execution_status: String,
    #[serde(deserialize_with = "string")]
    pub last_execution_start: String,
    #[serde(deserialize_with = "string")]
    pub last_execution_end: String,
    #[serde(deserialize_with = "string")]
    pub last_error_message: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ScheduledTask {
    pub fn is_running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running") || self.is_cancelling()
    }

    pub fn is_cancelling(&self) -> bool {
        self.state.eq_ignore_ascii_case("cancelling")
            || self.state.eq_ignore_ascii_case("canceling")
    }

    pub fn is_trickplay(&self) -> bool {
        self.key
            .trim()
            .eq_ignore_ascii_case("refreshtrickplayimages")
            || self.name.to_ascii_lowercase().contains("trickplay")
    }

    pub fn is_library_scan(&self) -> bool {
        self.key.trim().eq_ignore_ascii_case("refreshlibrary")
    }

    pub fn is_highlighted(&self) -> bool {
        self.is_running() || self.is_trickplay() || self.is_library_scan()
    }

    pub fn state_key(&self) -> &'static str {
        if self.state.eq_ignore_ascii_case("running") {
            "Running"
        } else if self.is_cancelling() {
            "Cancelling"
        } else {
            "Idle"
        }
    }

    pub fn state_tone(&self) -> &'static str {
        if self.state.eq_ignore_ascii_case("running") {
            "success"
        } else if self.is_cancelling() {
            "warning"
        } else {
            "muted"
        }
    }

    pub fn progress_clamped(&self) -> Option<f64> {
        self.current_progress_pct
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
    }

    /// Percentage label for the running task's meter, with the locale's decimal separator
    /// ("46.5%" in en, "46,5%" in de), matching the drawer's `format_locale_decimal` output.
    /// Whole percentages drop the fraction ("84%").
    pub fn format_progress(&self, locale: &str) -> Option<String> {
        let pct = self.progress_clamped()?;
        let pct_tenths = (pct * 10.0).round() / 10.0;
        let decimals = if pct_tenths.fract() == 0.0 { 0 } else { 1 };
        Some(format!(
            "{}%",
            format_locale_decimal(pct_tenths, decimals, locale)
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Dashboard {
    #[serde(deserialize_with = "nullable")]
    pub servers: Vec<ProviderStatus>,
    #[serde(deserialize_with = "nullable")]
    pub active_sessions: Vec<PlaybackSession>,
    #[serde(deserialize_with = "nullable")]
    pub scheduled_tasks: Vec<ScheduledTask>,
    #[serde(deserialize_with = "nullable")]
    pub live_summary: StreamingSummaryContract,
    pub updated_at: String,
    #[serde(deserialize_with = "nullable")]
    pub analytics: DashboardAnalytics,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct StreamTypeDistribution {
    pub direct_play_count: i64,
    pub direct_play_pct: f64,
    pub direct_stream_count: i64,
    pub direct_stream_pct: f64,
    pub transcode_count: i64,
    pub transcode_pct: f64,
}

impl StreamTypeDistribution {
    pub(super) fn rows(&self, total_plays: i64) -> Vec<(&'static str, i64, f64)> {
        let known = self.direct_play_count + self.direct_stream_count + self.transcode_count;
        let unknown_count = (total_plays - known).max(0);
        let mut out = vec![
            (
                "Direct Play",
                self.direct_play_count,
                self.direct_play_pct.clamp(0.0, 100.0),
            ),
            (
                "Direct Stream",
                self.direct_stream_count,
                self.direct_stream_pct.clamp(0.0, 100.0),
            ),
            (
                "Transcode",
                self.transcode_count,
                self.transcode_pct.clamp(0.0, 100.0),
            ),
        ];
        if unknown_count > 0 {
            let unknown_pct = if total_plays > 0 {
                ((unknown_count as f64 / total_plays as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            out.push(("Unknown", unknown_count, unknown_pct));
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct BreakdownEntry {
    #[serde(deserialize_with = "string")]
    pub label: String,
    pub count: i64,
    pub pct: f64,
    pub watch_time_secs: i64,
    pub data_used_bytes: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct AnalyticsTimeSeriesPoint {
    #[serde(deserialize_with = "string")]
    pub date: String,
    pub plays: i64,
    pub watch_time_secs: f64,
    pub data_used_bytes: i64,
    pub peak_bandwidth_mbps: f64,
    pub direct_play_count: i64,
    pub direct_stream_count: i64,
    pub transcode_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct StreamingUserStat {
    #[serde(deserialize_with = "string")]
    pub user_id: String,
    #[serde(deserialize_with = "string")]
    pub user_name: String,
    #[serde(deserialize_with = "string")]
    pub provider: String,
    pub total_plays: i64,
    pub total_watch_secs: i64,
    pub total_data_bytes: i64,
    pub unique_items: i64,
    pub direct_play_count: i64,
    pub transcode_count: i64,
    pub avg_completion_pct: f64,
    #[serde(deserialize_with = "string")]
    pub last_device: String,
    #[serde(deserialize_with = "string")]
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct StreamingTitleStat {
    #[serde(deserialize_with = "string")]
    pub item_id: String,
    #[serde(deserialize_with = "string")]
    pub item_name: String,
    #[serde(deserialize_with = "string")]
    pub item_type: String,
    #[serde(deserialize_with = "string")]
    pub series_name: String,
    pub production_year: i32,
    #[serde(deserialize_with = "string")]
    pub provider: String,
    #[serde(deserialize_with = "string")]
    pub video_resolution: String,
    #[serde(deserialize_with = "string")]
    pub video_codec: String,
    pub total_plays: i64,
    pub unique_viewers: i64,
    pub total_watch_secs: i64,
    pub total_data_bytes: i64,
    pub avg_completion_pct: f64,
    #[serde(deserialize_with = "string")]
    pub last_watched_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DashboardAnalytics {
    pub window_days: i32,
    pub total_plays: i64,
    pub total_watch_time_secs: i64,
    pub total_data_used_bytes: i64,
    pub unique_users: i64,
    pub unique_titles: i64,
    pub avg_completion_pct: f64,
    pub peak_bandwidth_mbps: f64,
    pub stream_types: StreamTypeDistribution,
    #[serde(deserialize_with = "nullable")]
    pub media_type_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "nullable")]
    pub resolution_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "nullable")]
    pub codec_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "nullable")]
    pub audio_codec_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "nullable")]
    pub client_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "nullable")]
    pub hw_accel_breakdown: Vec<BreakdownEntry>,
    #[serde(deserialize_with = "string")]
    pub time_series_granularity: String,
    #[serde(deserialize_with = "nullable")]
    pub time_series: Vec<AnalyticsTimeSeriesPoint>,
    #[serde(deserialize_with = "nullable")]
    pub top_users: Vec<StreamingUserStat>,
    #[serde(deserialize_with = "nullable")]
    pub top_titles: Vec<StreamingTitleStat>,
    #[serde(deserialize_with = "nullable")]
    pub recent_history: Vec<HistoryItem>,
    #[serde(deserialize_with = "nullable")]
    pub historical_estimates: Vec<HistoryEstimate>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HistoryEstimate {
    pub provenance: String,
    #[serde(deserialize_with = "string")]
    pub records: String,
    #[serde(deserialize_with = "string")]
    pub undated_records: String,
    #[serde(deserialize_with = "number")]
    pub reported_watch_time_secs: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub time_series: Vec<EstimatePoint>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct EstimatePoint {
    pub date: String,
    #[serde(deserialize_with = "number")]
    pub watch_time_secs: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HistoryItem {
    pub id: i64,
    pub provider: String,
    pub server_id: String,
    pub user_id: String,
    pub user_name: String,
    pub item_id: String,
    pub item_name: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub provenance: String,
    pub policy_status: String,
    #[serde(deserialize_with = "number")]
    pub watched_secs: Option<f64>,
    pub included: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HistoryScope {
    pub snapshot_token: String,
    pub as_of: String,
    pub expires_at: String,
    pub permission_scope: String,
    pub date_semantics: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HistoryPage {
    #[serde(deserialize_with = "nullable")]
    pub scope: HistoryScope,
    #[serde(deserialize_with = "nullable")]
    pub items: Vec<HistoryItem>,
    pub next_cursor: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub counts: HistoryCounts,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ImportCapability {
    pub provider: String,
    pub server_id: String,
    pub json_batch_import_supported: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct HistoryCounts {
    #[serde(alias = "matching_records", deserialize_with = "number")]
    pub matching_records: Option<f64>,
    #[serde(alias = "available_records", deserialize_with = "number")]
    pub available_records: Option<f64>,
    #[serde(alias = "confirmed_plays", deserialize_with = "number")]
    pub confirmed_plays: Option<f64>,
    #[serde(alias = "watch_time_secs", deserialize_with = "number")]
    pub watch_time_secs: Option<f64>,
    #[serde(alias = "undated_records", deserialize_with = "number")]
    pub undated_records: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ImportCheckpoint {
    pub provider: String,
    pub server_id: String,
    pub source: String,
    pub checkpoint: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ImportStatus {
    pub max_batch_events: Option<usize>,
    #[serde(deserialize_with = "nullable")]
    pub capabilities: Vec<ImportCapability>,
    #[serde(deserialize_with = "nullable")]
    pub checkpoints: Vec<ImportCheckpoint>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

// Required identity fields deliberately have no defaults: malformed events fail closed.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ImportEvent {
    pub source_event_id: String,
    pub user_id: String,
    pub item_id: String,
    pub item_name: String,
    pub started_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ImportBatch {
    pub provider: String,
    pub server_id: String,
    pub server_name: Option<String>,
    pub source: String,
    pub checkpoint: String,
    pub expected_checkpoint: Option<String>,
    pub events: Vec<ImportEvent>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct PolicyTarget {
    pub provider: String,
    pub server_id: String,
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct TrackingPolicy {
    pub minimum_watch_secs: i64,
    pub reconnect_window_secs: i64,
    #[serde(deserialize_with = "nullable")]
    pub excluded_users: Vec<PolicyTarget>,
    #[serde(deserialize_with = "nullable")]
    pub excluded_libraries: Vec<PolicyTarget>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct UserBinding {
    pub af_user_id: i64,
    pub provider: String,
    pub server_id: String,
    pub provider_user_id: String,
    pub af_username: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct UserBindings {
    #[serde(deserialize_with = "nullable")]
    pub links: Vec<UserBinding>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OmittedSamples {
    pub session_samples: u64,
    pub bandwidth_samples: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl OmittedSamples {
    pub(super) fn has_omissions(&self) -> bool {
        self.session_samples > 0 || self.bandwidth_samples > 0
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ArchivePreview {
    pub mode: String,
    pub approval_token: String,
    pub expires_at: String,
    pub archive_counts: BTreeMap<String, u64>,
    pub target_counts: BTreeMap<String, u64>,
    pub plan: BTreeMap<String, BTreeMap<String, u64>>,
    pub replacement_counts: Option<BTreeMap<String, u64>>,
    pub replacement_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_samples: Option<OmittedSamples>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_telemetry_notice: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub conflicts: Vec<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ReconciliationPreview {
    pub preview_hash: String,
    pub approval_token: String,
    pub expires_at: String,
    pub total_affected_rows: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct PortableArchive {
    pub manifest: ArchiveManifest,
    pub data: BTreeMap<String, Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArchiveManifest {
    pub format: String,
    #[serde(default)]
    pub record_counts: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_samples: Option<OmittedSamples>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn import_permissions_fail_closed_and_required_event_identity_is_strict() {
        let status: ImportStatus = serde_json::from_value(
            json!({"capabilities":[{"provider":"plex","serverId":"s"}],"checkpoints":null}),
        )
        .unwrap();
        assert!(!status.capabilities[0].json_batch_import_supported);
        assert!(status.checkpoints.is_empty());
        assert!(serde_json::from_value::<ImportEvent>(json!({"itemName":"Only a name"})).is_err());
        let event: ImportEvent = serde_json::from_value(json!({"sourceEventId":"event-1","userId":"u","itemId":"i","itemName":"Title","startedAt":"2026-11-16T00:00:00Z","codec":"h264"})).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap()["codec"], "h264");
    }

    fn parse_dashboard_contract_fixture(
        raw: &str,
    ) -> Result<(Dashboard, Dashboard, Dashboard), String> {
        let root: Value = serde_json::from_str(raw)
            .map_err(|e| format!("malformed contract fixture JSON: {e}"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| "contract fixture root must be a JSON object".to_string())?;
        let decode_slot = |key: &str| -> Result<Dashboard, String> {
            let slot = obj
                .get(key)
                .ok_or_else(|| format!("contract fixture missing required '{key}' payload"))?;
            if !slot.is_object() {
                return Err(format!(
                    "contract fixture '{key}' payload must be an object"
                ));
            }
            serde_json::from_value::<Dashboard>(slot.clone())
                .map_err(|e| format!("failed to decode contract fixture '{key}' Dashboard: {e}"))
        };
        Ok((
            decode_slot("empty")?,
            decode_slot("populated")?,
            decode_slot("sessions")?,
        ))
    }

    #[test]
    fn streaming_contract_fixture_decodes_backend_dashboard_payloads() {
        let from_env = std::env::var_os("AF_STREAMING_CONTRACT_FIXTURE");
        let raw = if let Some(path) = &from_env {
            std::fs::read_to_string(path).unwrap_or_else(|e| {
                panic!(
                    "AF_STREAMING_CONTRACT_FIXTURE={:?} unreadable (fail-closed): {e}",
                    path
                )
            })
        } else {
            json!({
                "empty": {
                    "servers": [],
                    "activeSessions": [],
                    "analytics": { "windowDays": 30, "totalPlays": 0 }
                },
                "populated": {
                    "servers": [{ "provider": "jellyfin", "name": "Jellyfin", "status": "connected" }],
                    "activeSessions": [],
                    "analytics": { "windowDays": 30, "totalPlays": 2 }
                },
                "sessions": {
                    "servers": [],
                    "activeSessions": [{ "provider": "jellyfin", "sessionId": "s-1", "itemName": "Demo", "state": "playing" }],
                    "analytics": { "windowDays": 30, "totalPlays": 0 }
                }
            })
            .to_string()
        };

        let (empty, populated, sessions) = parse_dashboard_contract_fixture(&raw)
            .expect("AF_STREAMING_CONTRACT_FIXTURE must decode cleanly");
        assert_eq!(empty.analytics.total_plays, 0);
        assert!(populated.analytics.total_plays > 0);
        assert!(!sessions.active_sessions.is_empty());

        // Verify fail-closed rejection on malformed/missing-slot JSON.
        assert!(parse_dashboard_contract_fixture("{not json").is_err());
        assert!(parse_dashboard_contract_fixture(r#"{"empty":{}}"#).is_err());
    }

    #[test]
    fn malformed_session_payload_decodes_without_blanking_dashboard() {
        // Lenient deserializers must handle string/numeric/null booleans, comma-separated
        // lists, arrays, and unexpected types without collapsing Dashboard decode to default.
        let malformed = json!({
            "servers": [{ "provider": "plex", "name": "Plex", "status": "connected" }],
            "activeSessions": [
                {
                    "provider": "plex",
                    "sessionId": "mal-1",
                    "itemName": "Resilient Stream",
                    "playMethod": "Transcode",
                    "state": "playing",
                    "isLan": "true",
                    "isVideoDirect": 0,
                    "isAudioDirect": "false",
                    "transcodeThrottled": "not-a-bool",
                    "startedAtObserved": 1,
                    "hasArtwork": "TRUE",
                    "supportsMediaControl": 1,
                    "canSendMessage": "false",
                    "transcodeReasons": "VideoCodecNotSupported, SubtitleBurnIn , ",
                    "supportedCommands": { "unexpected": true }
                },
                {
                    "provider": "jellyfin",
                    "sessionId": "mal-2",
                    "itemName": "Null And Array Stream",
                    "playMethod": "DirectStream",
                    "state": "paused",
                    "isLan": null,
                    "isVideoDirect": 1,
                    "isAudioDirect": true,
                    "transcodeThrottled": null,
                    "startedAtObserved": null,
                    "transcodeReasons": [
                        "VideoCodecNotSupported",
                        42,
                        true,
                        null,
                        { "code": "X" },
                        ["nested"],
                        "  "
                    ],
                    "supportedCommands": ["PlayPause", null, { "bad": 1 }, ["sub"], 7, false, "  Stop  "]
                }
            ]
        });
        let decoded = crate::tabs::contracts::decode::<Dashboard>(&malformed);
        assert_eq!(decoded.servers.len(), 1);
        assert_eq!(decoded.active_sessions.len(), 2);

        let s1 = &decoded.active_sessions[0];
        assert_eq!(s1.item_name, "Resilient Stream");
        assert_eq!(s1.is_lan, Some(true));
        assert_eq!(s1.is_video_direct, Some(false));
        assert_eq!(s1.is_audio_direct, Some(false));
        assert_eq!(s1.transcode_throttled, None);
        assert!(s1.started_at_observed);
        assert!(s1.has_artwork);
        assert!(s1.supports_media_control);
        assert!(!s1.can_send_message);
        assert_eq!(
            s1.transcode_reasons,
            vec![
                "VideoCodecNotSupported".to_string(),
                "SubtitleBurnIn".to_string()
            ]
        );
        assert!(s1.supported_commands.is_empty());

        let s2 = &decoded.active_sessions[1];
        assert_eq!(s2.is_lan, None);
        assert_eq!(s2.is_video_direct, Some(true));
        assert_eq!(s2.is_audio_direct, Some(true));
        assert_eq!(s2.transcode_throttled, None);
        assert!(!s2.started_at_observed);
        // OR10/NR6: strings, numbers and bools are kept as text; null, objects and arrays are dropped.
        assert_eq!(
            s2.transcode_reasons,
            vec![
                "VideoCodecNotSupported".to_string(),
                "42".to_string(),
                "true".to_string()
            ]
        );
        assert_eq!(
            s2.supported_commands,
            vec![
                "PlayPause".to_string(),
                "7".to_string(),
                "false".to_string(),
                "Stop".to_string()
            ]
        );

        // Contract 11 / OR9: non-streaming `contracts::boolean` stays strict (rejects "TRUE"/"yes"/"1")
        let strict_user = crate::tabs::contracts::decode::<crate::tabs::contracts::UserRecord>(
            &json!({"isOauth": "TRUE", "totpEnabled": "yes"}),
        );
        assert!(!strict_user.is_oauth);
        assert!(!strict_user.totp_enabled);
        let strict_user_ok = crate::tabs::contracts::decode::<crate::tabs::contracts::UserRecord>(
            &json!({"isOauth": true, "totpEnabled": "true"}),
        );
        assert!(strict_user_ok.is_oauth);
        assert!(strict_user_ok.totp_enabled);
        let strict_summary = crate::tabs::contracts::decode::<StreamingSummaryContract>(
            &json!({"isDemoMode": "yes"}),
        );
        assert!(!strict_summary.is_demo_mode);
        let strict_summary_ok = crate::tabs::contracts::decode::<StreamingSummaryContract>(
            &json!({"isDemoMode": true}),
        );
        assert!(strict_summary_ok.is_demo_mode);
    }

    #[test]
    fn provider_status_ui_projection_ignores_volatile_extra_fields() {
        let first: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Atlas Jellyfin",
            "status": "connected",
            "serverId": "jf-atlas-01",
            "version": "10.11.4",
            "url": "http://127.0.0.1:8096",
            "enabled": true,
            "lastConnectedAt": "2026-12-03T18:00:00Z",
            "apiKeyMasked": "***1234",
            "libraryCounts": {
                "movies": 441,
                "series": 178,
                "episodes": 6506,
                "audio": 0,
                "collections": 58,
                "refreshedAt": "2026-12-03T18:00:00Z"
            }
        }))
        .unwrap();
        let second: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Atlas Jellyfin",
            "status": "connected",
            "serverId": "jf-atlas-01",
            "version": "10.11.4",
            "url": "http://127.0.0.1:8096",
            "enabled": true,
            "lastConnectedAt": "2026-12-03T18:00:15Z",
            "apiKeyMasked": "***9999",
            "libraryCounts": {
                "movies": 441,
                "series": 178,
                "episodes": 6506,
                "audio": 0,
                "collections": 58,
                "refreshedAt": "2026-12-03T18:00:15Z"
            }
        }))
        .unwrap();

        assert_ne!(first, second, "raw ProviderStatus still differs on extra");
        let p1 = first.ui_projection();
        let p2 = second.ui_projection();
        assert_eq!(p1, p2, "projection ignores volatile extra keys");
        assert_eq!(
            p1.to_provider_status(),
            p2.to_provider_status(),
            "projected ProviderStatus strips volatile extra"
        );
        assert!(p1.to_provider_status().extra.is_empty());
        assert!(p1
            .to_provider_status()
            .library_counts
            .unwrap()
            .extra
            .is_empty());

        let mut changed = second;
        changed.library_counts.as_mut().unwrap().movies = 442;
        assert_ne!(p1, changed.ui_projection());
    }
}
