//! The Streaming page's response types and the display helpers shared by its panels.
//!
//! The types are `af_models::api_streaming`, which `af-api` serializes. Everything here that hangs
//! off them is presentation, so it lives in extension traits and free functions.
pub(super) use af_models::api_streaming::history::{HistoryCounts, HistoryPage};
pub(super) use af_models::api_streaming::{
    ActiveStreamSession as PlaybackSession, BreakdownEntry, StreamTypeDistribution,
    StreamingAnalytics as DashboardAnalytics, StreamingDashboardResponse as Dashboard,
    StreamingHistoryEstimate as HistoryEstimate, StreamingHistoryItem,
    StreamingLibraryCounts as LibraryCounts, StreamingScheduledTask as ScheduledTask,
    StreamingServerStatus as ProviderStatus, StreamingTitleStat,
};

/// Ordered `(catalog_key, data_key, count)` rows for the library overview grid.
/// Always shows Movies, Series, and Episodes; includes Collections when present
/// and Audio when present or when Collections is zero.
pub(super) fn library_metric_entries(
    counts: &LibraryCounts,
) -> Vec<(&'static str, &'static str, u64)> {
    let count = |value: i32| u64::try_from(value).unwrap_or(0);
    let mut entries = vec![
        ("Movies", "movies", count(counts.movies)),
        ("Series", "series", count(counts.series)),
        ("Episodes", "episodes", count(counts.episodes)),
    ];
    if counts.collections > 0 {
        entries.push(("Collections", "collections", count(counts.collections)));
    }
    if counts.audio > 0 || counts.collections <= 0 {
        entries.push(("Audio", "audio", count(counts.audio)));
    }
    entries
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
// status helpers. Tokens compare case-insensitively (backends and fixtures send both
// `connected` and `Connected`), and surrounding whitespace is ignored.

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
    error_message: &'a str,
) -> Option<&'a str> {
    if provider_status_is(status, PROVIDER_ISSUE_STATUSES) {
        Some(provider_status_key(status))
    } else {
        (!error_message.trim().is_empty()).then_some(error_message)
    }
}

/// The dashboard's servers without `last_connected_at`, which every telemetry probe refreshes.
/// The page memoises this list, so a poll that changes nothing on screen does not re-render the
/// Live panels every five seconds.
pub(super) fn servers_without_probe_time(servers: &[ProviderStatus]) -> Vec<ProviderStatus> {
    servers
        .iter()
        .map(|server| ProviderStatus {
            last_connected_at: String::new(),
            ..server.clone()
        })
        .collect()
}

/// Whether the page can pause, stop or message this session.
pub(super) fn session_is_controllable(session: &PlaybackSession) -> bool {
    session.provider == "jellyfin"
        && session.supports_media_control
        && !session.session_id.is_empty()
}

pub(super) trait ScheduledTaskExt {
    fn is_running(&self) -> bool;
    fn is_cancelling(&self) -> bool;
    fn is_trickplay(&self) -> bool;
    fn is_library_scan(&self) -> bool;
    fn is_highlighted(&self) -> bool;
    fn state_key(&self) -> &'static str;
    fn state_tone(&self) -> &'static str;
    fn progress_clamped(&self) -> Option<f64>;
    /// Percentage label for the running task's meter, with the locale's decimal separator
    /// ("46.5%" in en, "46,5%" in de), matching the drawer's `format_locale_decimal` output.
    /// Whole percentages drop the fraction ("84%").
    fn format_progress(&self, locale: &str) -> Option<String>;
}

impl ScheduledTaskExt for ScheduledTask {
    fn is_running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running") || self.is_cancelling()
    }

    fn is_cancelling(&self) -> bool {
        self.state.eq_ignore_ascii_case("cancelling")
            || self.state.eq_ignore_ascii_case("canceling")
    }

    fn is_trickplay(&self) -> bool {
        self.key
            .trim()
            .eq_ignore_ascii_case("refreshtrickplayimages")
            || self.name.to_ascii_lowercase().contains("trickplay")
    }

    fn is_library_scan(&self) -> bool {
        self.key.trim().eq_ignore_ascii_case("refreshlibrary")
    }

    fn is_highlighted(&self) -> bool {
        self.is_running() || self.is_trickplay() || self.is_library_scan()
    }

    fn state_key(&self) -> &'static str {
        if self.state.eq_ignore_ascii_case("running") {
            "Running"
        } else if self.is_cancelling() {
            "Cancelling"
        } else {
            "Idle"
        }
    }

    fn state_tone(&self) -> &'static str {
        if self.state.eq_ignore_ascii_case("running") {
            "success"
        } else if self.is_cancelling() {
            "warning"
        } else {
            "muted"
        }
    }

    fn progress_clamped(&self) -> Option<f64> {
        self.current_progress_pct
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
    }

    fn format_progress(&self, locale: &str) -> Option<String> {
        let pct = self.progress_clamped()?;
        let pct_tenths = (pct * 10.0).round() / 10.0;
        let decimals = if pct_tenths.fract() == 0.0 { 0 } else { 1 };
        Some(format!(
            "{}%",
            format_locale_decimal(pct_tenths, decimals, locale)
        ))
    }
}

/// `(catalog_key, plays, percent)` rows for the delivery-method split. Plays without a known
/// method fill an "Unknown" row, so the rows always add up to `total_plays`.
pub(super) fn stream_type_rows(
    types: &StreamTypeDistribution,
    total_plays: i32,
) -> Vec<(&'static str, i64, f64)> {
    let row = |label, count: i32, pct: f64| (label, i64::from(count), pct.clamp(0.0, 100.0));
    let mut out = vec![
        row(
            "Direct Play",
            types.direct_play_count,
            types.direct_play_pct,
        ),
        row(
            "Direct Stream",
            types.direct_stream_count,
            types.direct_stream_pct,
        ),
        row("Transcode", types.transcode_count, types.transcode_pct),
    ];
    let known: i64 = out.iter().map(|(_, count, _)| count).sum();
    let total = i64::from(total_plays);
    let unknown = total - known;
    if unknown > 0 {
        let pct = (unknown as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        out.push(("Unknown", unknown, pct));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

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
}
