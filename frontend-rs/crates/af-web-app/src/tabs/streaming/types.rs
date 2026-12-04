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

    /// Ordered `(catalog_key, data_key, count)` rows for the library overview grid.
    /// Always shows Movies, Series, and Episodes; includes Collections when present
    /// and Audio when present or when Collections is zero.
    #[cfg(test)]
    pub fn metric_entries(&self) -> Vec<(&'static str, &'static str, u64)> {
        self.ui_projection().metric_entries()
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
    fn connection_summary_surfaces_failures_and_reported_errors() {
        let provider = |status: &str, error: Option<&str>| ProviderStatus {
            status: status.to_owned(),
            error_message: error.map(str::to_owned),
            ..Default::default()
        };
        let issue = |p: &ProviderStatus| {
            provider_connection_issue(&p.status, p.error_message.as_deref()).map(str::to_owned)
        };
        assert_eq!(issue(&provider("connected", None)), None);
        assert_eq!(issue(&provider("unconfigured", None)), None);
        assert_eq!(
            issue(&provider("disconnected", Some("Timed out"))).as_deref(),
            Some("Disconnected")
        );
        assert_eq!(
            issue(&provider("configured", Some("Timed out"))).as_deref(),
            Some("Timed out")
        );
        assert_eq!(
            issue(&provider("Disconnected", None)).as_deref(),
            Some("Disconnected")
        );
        assert_eq!(issue(&provider("configured", Some("  "))), None);
    }

    #[test]
    fn provider_status_helpers_compare_tokens_case_insensitively() {
        assert_eq!(provider_status_key("connected"), "Connected");
        assert_eq!(provider_status_key("Connected"), "Connected");
        assert_eq!(provider_status_key(" OFFLINE "), "Offline");
        assert_eq!(provider_status_key("Coming soon"), "Coming soon");
        assert_eq!(provider_status_key("coming_soon"), "Coming soon");
        assert_eq!(provider_status_key(""), "Unrecorded");
        assert_eq!(provider_status_key("   "), "Unrecorded");
        assert_eq!(provider_status_key("rebooting"), "rebooting");
        assert_eq!(provider_status_tone("Connected"), "success");
        assert_eq!(provider_status_tone("connected"), "success");
        assert_eq!(provider_status_tone("Unconfigured"), "warning");
        assert_eq!(provider_status_tone("DEGRADED"), "warning");
        assert_eq!(provider_status_tone("Error"), "danger");
        assert_eq!(provider_status_tone("disconnected"), "danger");
        assert_eq!(provider_status_tone("configured"), "muted");
        assert_eq!(provider_status_tone("demo"), "muted");
        assert_eq!(provider_status_tone(""), "muted");
    }

    #[test]
    fn provider_tokens_have_human_translation_keys_and_keep_future_metadata() {
        for (token, key) in [
            ("coming_soon", "Coming soon"),
            ("unconfigured", "Unconfigured"),
            ("connected", "Connected"),
            ("degraded", "Degraded"),
            ("offline", "Offline"),
            ("configured", "Configured"),
        ] {
            let record: ProviderStatus =
                serde_json::from_value(json!({"status":token,"future":{"enabled":true}})).unwrap();
            assert_eq!(provider_status_key(&record.status), key);
            assert_eq!(
                serde_json::to_value(record).unwrap()["future"]["enabled"],
                true
            );
        }
    }

    #[test]
    fn optional_live_counters_and_unknown_session_metadata_survive() {
        let dashboard: Dashboard = serde_json::from_value(json!({"servers":null,"liveSummary":null,"analytics":null,"activeSessions":[{"provider":"jellyfin","sessionId":"live","supportsMediaControl":true,"progressPct":"25.5","audioChannels":6,"futureCodec":"av2"}]})).unwrap();
        let session = &dashboard.active_sessions[0];
        assert!(dashboard.servers.is_empty());
        assert!(session.controllable());
        assert_eq!(session.progress_pct, Some(25.5));
        assert_eq!(session.audio_channels, "6");
        assert_eq!(serde_json::to_value(session).unwrap()["futureCodec"], "av2");
        assert!(!PlaybackSession::default().controllable());
    }

    #[test]
    fn history_snapshot_keeps_cursor_scope_and_unrecognized_evidence() {
        let page: HistoryPage = serde_json::from_value(json!({"scope":{"snapshotToken":"scope-1","revision":8},"nextCursor":"next-1","items":[{"id":42,"watchedSecs":null,"customEvidence":{"source":"upstream"}}]})).unwrap();
        assert_eq!(page.scope.snapshot_token, "scope-1");
        assert_eq!(page.next_cursor.as_deref(), Some("next-1"));
        assert_eq!(page.items[0].id, 42);
        assert_eq!(page.items[0].watched_secs, None);
        let value = serde_json::to_value(page).unwrap();
        assert_eq!(value["items"][0]["customEvidence"]["source"], "upstream");
        assert_eq!(value["scope"]["revision"], 8);
    }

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

    #[test]
    fn import_preview_round_trips_identity_and_opaque_checkpoint_without_inventing_fields() {
        let preview: ImportBatch = serde_json::from_value(json!({"provider":"jellyfin","serverId":"verified","serverName":"Media","source":"json","checkpoint":"opaque-next","expectedCheckpoint":null,"events":[{"sourceEventId":"e1","userId":"u","itemId":"i","itemName":"Title","startedAt":"2026-11-16T00:00:00Z"}],"futureReceipt":"v2"})).unwrap();
        assert_eq!(preview.server_id, "verified");
        assert!(preview.expected_checkpoint.is_none());
        assert_eq!(preview.events[0].source_event_id, "e1");
        let value = serde_json::to_value(preview).unwrap();
        assert_eq!(value["checkpoint"], "opaque-next");
        assert_eq!(value["futureReceipt"], "v2");
        assert!(
            serde_json::from_value::<ImportBatch>(json!({"provider":"jellyfin","events":[]}))
                .is_err()
        );
    }

    #[test]
    fn policy_binding_and_archive_summaries_preserve_versioned_fields() {
        let policy: TrackingPolicy = serde_json::from_value(json!({"minimumWatchSecs":30,"excludedUsers":[{"provider":"jellyfin","serverId":"s","id":"u"}],"historyRevision":9})).unwrap();
        assert_eq!(policy.excluded_users[0].id, "u");
        assert_eq!(serde_json::to_value(policy).unwrap()["historyRevision"], 9);
        let links: UserBindings = serde_json::from_value(
            json!({"links":[{"afUserId":3,"providerUserId":"remote","serverId":"s"}]}),
        )
        .unwrap();
        assert_eq!(links.links[0].af_user_id, 3);
        let preview: ArchivePreview = serde_json::from_value(
            json!({"approvalToken":"receipt","archiveCounts":{"history":2},"plan":{"insert":{"history":2}}}),
        )
        .unwrap();
        assert_eq!(preview.archive_counts["history"], 2);
        assert_eq!(
            serde_json::to_value(preview).unwrap()["plan"]["insert"]["history"],
            2
        );
    }
    #[test]
    fn history_counts_accept_live_snake_case_and_versioned_camel_case_fields() {
        for value in [
            json!({"matching_records":5,"confirmed_plays":2,"watch_time_secs":60}),
            json!({"matchingRecords":5,"confirmedPlays":2,"watchTimeSecs":60}),
        ] {
            let counts: HistoryCounts = serde_json::from_value(value).unwrap();
            assert_eq!(counts.matching_records, Some(5.0));
            assert_eq!(counts.confirmed_plays, Some(2.0));
            assert_eq!(counts.watch_time_secs, Some(60.0));
            assert_eq!(counts.undated_records, None);
        }
    }

    #[test]
    fn archive_summary_requires_manifest_and_object_data_but_keeps_extensions() {
        let archive: PortableArchive = serde_json::from_value(json!({"manifest":{"format":"aetherflow.streaming-history","formatVersion":1,"recordCounts":{"history":2}},"data":{"history":[]},"futureReceipt":true})).unwrap();
        assert_eq!(archive.manifest.record_counts["history"], 2);
        assert_eq!(archive.manifest.omitted_samples, None);
        assert_eq!(
            serde_json::to_value(archive).unwrap()["futureReceipt"],
            true
        );
        let partial: PortableArchive = serde_json::from_value(json!({"manifest":{"format":"aetherflow.streaming-history","formatVersion":1,"recordCounts":{"history":2},"omittedSamples":{"sessionSamples":15,"bandwidthSamples":4}},"data":{"history":[]}})).unwrap();
        assert_eq!(
            partial.manifest.omitted_samples,
            Some(OmittedSamples {
                session_samples: 15,
                bandwidth_samples: 4,
                extra: BTreeMap::new(),
            })
        );
        assert!(serde_json::from_value::<PortableArchive>(
            json!({"manifest":{"format":"aetherflow.streaming-history"},"data":[]})
        )
        .is_err());
    }

    #[test]
    fn dashboard_analytics_decodes_distributions_and_unknown_stream_type_bucket() {
        let dashboard: Dashboard = serde_json::from_value(json!({
            "analytics": {
                "windowDays": 30,
                "totalPlays": 10,
                "totalWatchTimeSecs": 5400,
                "totalDataUsedBytes": 2147483648_i64,
                "uniqueUsers": 2,
                "uniqueTitles": 3,
                "peakBandwidthMbps": 42.5,
                "streamTypes": {
                    "directPlayCount": 6,
                    "directPlayPct": 60.0,
                    "directStreamCount": 2,
                    "directStreamPct": 20.0,
                    "transcodeCount": 1,
                    "transcodePct": 10.0
                },
                "mediaTypeBreakdown": [
                    { "label": "Movie", "count": 7, "pct": 70.0, "watchTimeSecs": 4200, "dataUsedBytes": 1610612736_i64 }
                ],
                "resolutionBreakdown": null,
                "codecBreakdown": [],
                "timeSeriesGranularity": "daily",
                "timeSeries": [
                    { "date": "2026-11-18", "plays": 4, "watchTimeSecs": 2000, "dataUsedBytes": 1073741824_i64, "peakBandwidthMbps": 25.0, "directPlayCount": 3, "directStreamCount": 1, "transcodeCount": 0 }
                ],
                "topUsers": [
                    { "userId": "u1", "userName": "alice", "provider": "jellyfin", "totalPlays": 6, "totalWatchSecs": 3600, "totalDataBytes": 1073741824_i64 }
                ],
                "topTitles": [
                    { "itemId": "m1", "itemName": "Blade Runner", "videoResolution": "2160p", "videoCodec": "hevc", "totalPlays": 5, "totalDataBytes": 1073741824_i64 }
                ]
            }
        }))
        .unwrap();
        assert_eq!(dashboard.analytics.total_plays, 10);
        assert_eq!(dashboard.analytics.media_type_breakdown.len(), 1);
        assert!(dashboard.analytics.resolution_breakdown.is_empty());
        let rows = dashboard
            .analytics
            .stream_types
            .rows(dashboard.analytics.total_plays);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3].0, "Unknown");
        assert_eq!(rows[3].1, 1);
        assert!((rows[3].2 - 10.0).abs() < 0.01);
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
    fn old_peer_payload_without_new_streaming_fields_decodes_cleanly() {
        let old_payload = json!({
            "servers": [{ "provider": "jellyfin", "name": "Old JF", "status": "connected" }],
            "activeSessions": [{
                "provider": "jellyfin",
                "sessionId": "old-1",
                "serverName": "Old JF",
                "userName": "alice",
                "itemName": "Classic Film",
                "itemType": "Movie",
                "playMethod": "DirectPlay",
                "state": "playing",
                "progressPct": 42.0,
                "positionSecs": 420,
                "durationSecs": 1000,
                "videoCodec": "HEVC",
                "audioCodec": "AAC",
                "bandwidthMbps": 12.5,
                "bitrateBps": 12500000,
                "startedAt": "2026-11-01T09:50:00Z"
            }],
            "liveSummary": {
                "activeStreams": 1,
                "directPlayCount": 1,
                "directStreamCount": 0,
                "transcodeCount": 0,
                "totalBandwidthMbps": 12.5
            },
            "updatedAt": "2026-11-01T10:00:00Z"
        });
        let old_dash = crate::tabs::contracts::decode::<Dashboard>(&old_payload);
        assert_eq!(old_dash.servers.len(), 1);
        assert_eq!(old_dash.active_sessions.len(), 1);
        let s = &old_dash.active_sessions[0];
        assert_eq!(s.item_name, "Classic Film");
        assert_eq!(s.buffered_secs, None);
        assert_eq!(s.transcode_speed, None);
        assert_eq!(s.transcode_throttled, None);
        assert_eq!(s.is_lan, None);
        assert_eq!(s.is_video_direct, None);
        assert_eq!(s.is_audio_direct, None);
        assert!(!s.started_at_observed);
        assert!(s.transcode_reasons.is_empty());
        assert!(s.supported_commands.is_empty());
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
    fn provider_status_decodes_library_counts_and_formats_metric_entries() {
        let missing: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Jellyfin",
            "status": "connected"
        }))
        .unwrap();
        assert_eq!(missing.library_counts, None);

        let jellyfin: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Jellyfin",
            "status": "connected",
            "version": "10.11.4",
            "libraryCounts": {
                "movies": 441,
                "series": 178,
                "episodes": "6506",
                "audio": -5,
                "collections": 58
            }
        }))
        .unwrap();
        let counts = jellyfin.library_counts.expect("library counts decoded");
        assert_eq!(counts.movies, 441);
        assert_eq!(counts.series, 178);
        assert_eq!(counts.episodes, 6506);
        assert_eq!(counts.audio, 0);
        assert_eq!(counts.collections, 58);
        assert_eq!(
            counts.metric_entries(),
            vec![
                ("Movies", "movies", 441),
                ("Series", "series", 178),
                ("Episodes", "episodes", 6506),
                ("Collections", "collections", 58),
            ]
        );

        let with_audio_and_collections = LibraryCounts {
            movies: 1420,
            series: 318,
            episodes: 14890,
            audio: 26400,
            collections: 64,
            extra: BTreeMap::new(),
        };
        assert_eq!(
            with_audio_and_collections.metric_entries(),
            vec![
                ("Movies", "movies", 1420),
                ("Series", "series", 318),
                ("Episodes", "episodes", 14890),
                ("Collections", "collections", 64),
                ("Audio", "audio", 26400),
            ]
        );

        let plex = LibraryCounts {
            movies: 412,
            series: 85,
            episodes: 0,
            audio: 980,
            collections: 0,
            extra: BTreeMap::new(),
        };
        assert_eq!(
            plex.metric_entries(),
            vec![
                ("Movies", "movies", 412),
                ("Series", "series", 85),
                ("Episodes", "episodes", 0),
                ("Audio", "audio", 980),
            ]
        );

        assert_eq!(format_library_count(441, "en"), "441");
        assert_eq!(format_library_count(6506, "en"), "6,506");
        assert_eq!(format_library_count(6506, "de"), "6.506");
        assert_eq!(format_library_count(6506, "fr"), "6\u{202f}506");
        assert_eq!(format_library_count(1_234_567, "en"), "1,234,567");
    }

    #[test]
    fn format_locale_decimal_shares_locale_separators_with_counts() {
        assert_eq!(format_locale_decimal(92.4, 1, "en"), "92.4");
        assert_eq!(format_locale_decimal(92.4, 1, "de"), "92,4");
        assert_eq!(format_locale_decimal(92.4, 1, "dk"), "92,4");
        assert_eq!(format_locale_decimal(92.4, 1, "es"), "92,4");
        assert_eq!(format_locale_decimal(92.4, 1, "fr"), "92,4");
        assert_eq!(format_locale_decimal(92.4, 1, "zh"), "92.4");
        assert_eq!(format_locale_decimal(1234.56, 2, "en"), "1,234.56");
        assert_eq!(format_locale_decimal(1234.56, 2, "de"), "1.234,56");
        assert_eq!(format_locale_decimal(1234.56, 2, "fr"), "1\u{202f}234,56");
        assert_eq!(format_locale_decimal(23.976, 2, "de"), "23,98");
        assert_eq!(format_locale_decimal(1234.4, 0, "de"), "1.234");
        assert_eq!(format_locale_decimal(-5.0, 1, "en"), "0.0");
        assert_eq!(format_locale_decimal(f64::NAN, 1, "fr"), "0,0");
        assert_eq!(format_locale_decimal(f64::INFINITY, 1, "de"), "0,0");
    }

    #[test]
    fn scheduled_task_progress_uses_locale_decimal_separator() {
        let task = |pct: f64| ScheduledTask {
            current_progress_pct: Some(pct),
            ..Default::default()
        };
        assert_eq!(task(46.5).format_progress("en").as_deref(), Some("46.5%"));
        assert_eq!(task(46.5).format_progress("de").as_deref(), Some("46,5%"));
        assert_eq!(task(46.5).format_progress("fr").as_deref(), Some("46,5%"));
        assert_eq!(task(46.5).format_progress("zh").as_deref(), Some("46.5%"));
        assert_eq!(task(84.0).format_progress("de").as_deref(), Some("84%"));
        assert_eq!(task(99.96).format_progress("de").as_deref(), Some("100%"));
        assert_eq!(task(150.0).format_progress("en").as_deref(), Some("100%"));
        assert_eq!(task(f64::NAN).format_progress("en"), None);
        assert_eq!(ScheduledTask::default().format_progress("en"), None);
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
