use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Streaming Telemetry Monitor
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct StreamingLibraryCounts {
    #[serde(default)]
    pub movies: i32,
    #[serde(default)]
    pub series: i32,
    #[serde(default)]
    pub episodes: i32,
    #[serde(default)]
    pub audio: i32,
    #[serde(default)]
    pub collections: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingServerStatus {
    pub provider: String,
    pub name: String,
    pub url: String,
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
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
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
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub series_name: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub series_id: String,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub season_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub episode_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub production_year: i32,
    pub has_artwork: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub artwork_item_id: String,
    pub state: String,
    pub position_secs: i64,
    pub duration_secs: i64,
    pub progress_pct: f64,
    pub play_method: String,
    pub container: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub target_container: String,
    pub video_codec: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub target_video_codec: String,
    pub video_resolution: String,
    pub video_range: String,
    #[serde(skip_serializing_if = "is_zero_f64", default)]
    pub video_framerate: f64,
    pub is_video_direct: bool,
    pub audio_codec: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub target_audio_codec: String,
    pub audio_channels: i32,
    pub audio_layout: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub audio_language: String,
    pub is_audio_direct: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub subtitle_codec: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub subtitle_language: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub hw_accel: String,
    #[serde(default)]
    pub transcode_reasons: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_f64", default)]
    pub transcode_progress_pct: f64,
    #[serde(skip_serializing_if = "is_zero_f64", default)]
    pub transcode_fps: f64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub transcode_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub transcode_throttled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub buffered_secs: Option<i64>,
    pub bitrate_bps: i64,
    pub bandwidth_mbps: f64,
    pub session_data_bytes: i64,
    pub started_at: String,
    #[serde(default)]
    pub started_at_observed: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub play_session_id: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub media_source_id: String,
    pub supports_media_control: bool,
    pub supports_remote_control: bool,
    pub can_send_message: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub supported_commands: Vec<String>,
}

fn is_zero_f64(val: &f64) -> bool {
    *val == 0.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingLiveSummary {
    pub active_streams: i32,
    pub direct_play_count: i32,
    pub direct_stream_count: i32,
    pub transcode_count: i32,
    pub total_bitrate_bps: i64,
    pub total_bandwidth_mbps: f64,
    pub active_session_bytes: i64,
    pub lan_streams: i32,
    pub wan_streams: i32,
    #[serde(default)]
    pub hw_transcode_count: i32,
    #[serde(default)]
    pub sw_transcode_count: i32,
    pub is_demo_mode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamTypeDistribution {
    pub direct_play_count: i32,
    pub direct_play_pct: f64,
    pub direct_stream_count: i32,
    pub direct_stream_pct: f64,
    pub transcode_count: i32,
    pub transcode_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BreakdownEntry {
    pub label: String,
    pub count: i32,
    pub pct: f64,
    pub watch_time_secs: i64,
    pub data_used_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingTimeSeriesPoint {
    pub date: String,
    pub plays: i32,
    pub watch_time_secs: i64,
    pub data_used_bytes: i64,
    pub peak_bandwidth_mbps: f64,
    pub direct_play_count: i32,
    pub direct_stream_count: i32,
    pub transcode_count: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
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
    pub avg_completion_pct: f64,
    pub last_device: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingTitleStat {
    pub item_id: String,
    pub item_name: String,
    pub item_type: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub series_name: String,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub production_year: i32,
    pub provider: String,
    pub video_resolution: String,
    pub video_codec: String,
    pub total_plays: i32,
    pub unique_viewers: i32,
    pub total_watch_secs: i64,
    pub total_data_bytes: i64,
    pub avg_completion_pct: f64,
    pub last_watched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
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
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub series_name: String,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub season_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub episode_number: i32,
    #[serde(skip_serializing_if = "is_zero_i32", default)]
    pub production_year: i32,
    pub play_method: String,
    pub container: String,
    pub video_codec: String,
    pub video_resolution: String,
    pub audio_codec: String,
    pub audio_channels: i32,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub hw_accel: String,
    pub bitrate_bps: i64,
    pub bandwidth_mbps: f64,
    pub duration_secs: i64,
    pub watched_secs: i64,
    pub data_used_bytes: i64,
    pub completion_pct: f64,
    pub started_at: String,
    pub last_seen_at: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingHistoryEstimate {
    pub provenance: String,
    pub records: i64,
    pub reported_watch_time_secs: i64,
    pub undated_records: i64,
    pub time_series: Vec<StreamingTimeSeriesPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingAnalytics {
    pub window_days: i32,
    pub total_plays: i32,
    pub total_watch_time_secs: i64,
    pub total_data_used_bytes: i64,
    pub unique_users: i32,
    pub unique_titles: i32,
    pub avg_completion_pct: f64,
    pub peak_bandwidth_mbps: f64,
    pub stream_types: StreamTypeDistribution,
    pub media_type_breakdown: Vec<BreakdownEntry>,
    pub resolution_breakdown: Vec<BreakdownEntry>,
    pub codec_breakdown: Vec<BreakdownEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_codec_breakdown: Vec<BreakdownEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub client_breakdown: Vec<BreakdownEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hw_accel_breakdown: Vec<BreakdownEntry>,
    #[serde(default)]
    pub time_series_granularity: String,
    pub time_series: Vec<StreamingTimeSeriesPoint>,
    pub top_users: Vec<StreamingUserStat>,
    pub top_titles: Vec<StreamingTitleStat>,
    pub recent_history: Vec<StreamingHistoryItem>,
    #[serde(default)]
    pub historical_estimates: Vec<StreamingHistoryEstimate>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StreamingScheduledTask {
    pub id: String,
    #[serde(default)]
    pub key: String,
    pub provider: String,
    #[serde(default)]
    pub server_name: String,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub current_progress_pct: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub last_execution_status: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub last_execution_start: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub last_execution_end: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub last_error_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamingDashboardResponse {
    pub servers: Vec<StreamingServerStatus>,
    pub live_summary: StreamingLiveSummary,
    pub active_sessions: Vec<ActiveStreamSession>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheduled_tasks: Vec<StreamingScheduledTask>,
    pub analytics: StreamingAnalytics,
    pub updated_at: String,
}

static DEMO_STREAMING_MODE: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));

pub fn set_streaming_demo_mode(enabled: bool) {
    if let Ok(mut guard) = DEMO_STREAMING_MODE.lock() {
        *guard = enabled;
    }
}

pub fn is_streaming_demo_mode() -> bool {
    DEMO_STREAMING_MODE
        .lock()
        .map(|guard| *guard)
        .unwrap_or(false)
}

pub fn validate_server_url(raw_url: &str) -> anyhow::Result<String> {
    let parsed = url::Url::parse(raw_url.trim())
        .map_err(|_| anyhow::anyhow!("Invalid server URL format"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        anyhow::bail!("URL scheme must be http or https");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("URL must not contain credentials");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        anyhow::bail!("URL must not include query parameters or fragments");
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("URL host is required"))?
        .to_lowercase();
    if host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok_and(forbidden_streaming_ip)
        || host == "metadata.google.internal"
        || host.ends_with(".metadata.google.internal")
        || host == "metadata.goog"
        || host == "instance-data"
    {
        anyhow::bail!("Disallowed target host");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

pub fn forbidden_streaming_ip(address: std::net::IpAddr) -> bool {
    let block_cgnat = env::var("AETHERFLOW_BLOCK_CGNAT")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    match address {
        std::net::IpAddr::V4(address) => {
            let octets = address.octets();
            address.is_unspecified()
                || address.is_link_local()
                || octets[0] == 0
                || (block_cgnat && octets[0] == 100 && (octets[1] & 0xc0) == 64)
                || octets == [168, 63, 129, 16]
                || (octets[0] == 192
                    && ((octets[1] == 0 && (octets[2] == 0 || octets[2] == 2))
                        || (octets[1] == 88 && octets[2] == 99)))
                || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
                || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
                || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
                || octets[0] >= 224
        }
        std::net::IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map(|mapped| forbidden_streaming_ip(mapped.into()))
            .unwrap_or_else(|| {
                if address.is_loopback() {
                    return false;
                }
                if address.is_unspecified()
                    || address.is_multicast()
                    || address.is_unicast_link_local()
                {
                    return true;
                }
                let segments = address.segments();
                if (segments[0] & 0xfe00) == 0xfc00 {
                    return segments[..2] == [0xfd00, 0x0ec2];
                }
                if (segments[0] & 0xe000) != 0x2000 {
                    return true;
                }
                (segments[0] == 0x2001 && (segments[1] < 0x0200 || segments[1] == 0x0db8))
                    || segments[0] == 0x2002
                    || (segments[0] == 0x3fff && segments[1] < 0x1000)
            }),
    }
}

struct StreamingResolver;

impl reqwest::dns::Resolve for StreamingResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let hostname = name.as_str().to_string();
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((hostname.as_str(), 0))
                .await?
                .collect();
            if addresses.is_empty()
                || addresses
                    .iter()
                    .any(|address| forbidden_streaming_ip(address.ip()))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Disallowed resolved media-server address",
                )
                .into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

pub fn streaming_http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(std::sync::Arc::new(StreamingResolver))
}

/// Returns `true` when `play_method` represents a server-buffered stream
/// (Transcode or DirectStream). DirectPlay, empty, and unknown methods return `false`.
pub fn supports_server_buffer_method(play_method: &str) -> bool {
    matches!(
        play_method.trim().to_ascii_lowercase().as_str(),
        "transcode" | "transcoding" | "directstream" | "direct_stream" | "direct stream"
    )
}

/// Returns `true` when `raw` names a still-image codec commonly used for
/// embedded cover art rather than video (`mjpeg`, `mjpg`, `png`, `jpeg`, `jpg`,
/// `bmp`, `gif`, `webp`; case-insensitive, trimmed).
pub fn is_image_codec(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "mjpeg" | "mjpg" | "png" | "jpeg" | "jpg" | "bmp" | "gif" | "webp"
    )
}

/// Returns `true` when `raw` names an audio-like item type under Contract 17
/// (`audio`, `audiobook`, `track`, `podcast`, `musicvideo`, `music_video`,
/// `music video`; case-insensitive, trimmed).
pub fn is_audio_like_item_type(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "audio" | "audiobook" | "track" | "podcast" | "musicvideo" | "music_video" | "music video"
    )
}

/// Returns `true` when `raw` names the audio-only transcode sentinel
/// (`"audio-only"`, `"audio only"`, or `"audio_only"`, case-insensitive, trimmed).
pub fn is_audio_only_hw_accel(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "audio-only" | "audio only" | "audio_only"
    )
}

/// Returns `true` when `raw` names a real hardware acceleration engine rather
/// than an empty, unknown, audio-only, or software/CPU sentinel
/// (`""`, `"none"`, `"software"`, `"sw"`, `"cpu"`, `"software cpu"`, `"unknown"`,
/// `"audio-only"`, `"audio only"`, `"audio_only"`).
pub fn is_hardware_accel(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_audio_only_hw_accel(trimmed) {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "none" | "software" | "sw" | "cpu" | "software cpu" | "unknown"
    )
}

/// Computes seconds buffered ahead of `position_secs` from a transcoder
/// completion percentage (`0.0..=100.0`, e.g. Jellyfin/Emby
/// `TranscodingInfo.CompletionPercentage` or Plex `TranscodeSession.progress`).
///
/// Returns `None` for Direct Play, unknown play methods, or when inputs are missing/invalid.
/// Clamps the result to `0..=remaining_duration`.
pub fn compute_buffered_secs_from_pct(
    play_method: &str,
    completion_pct: Option<f64>,
    position_secs: i64,
    duration_secs: i64,
) -> Option<i64> {
    if !supports_server_buffer_method(play_method) || duration_secs <= 0 {
        return None;
    }
    let pct = completion_pct?;
    if !pct.is_finite() || pct < 0.0 {
        return None;
    }
    let clamped_pct = pct.clamp(0.0, 100.0);
    let pos = position_secs.clamp(0, duration_secs);
    let remaining = (duration_secs - pos).max(0);
    let buffered_pos = ((clamped_pct / 100.0) * duration_secs as f64).round() as i64;
    Some((buffered_pos - pos).clamp(0, remaining))
}

/// Computes seconds buffered ahead of `position_secs` for a Plex session.
///
/// Prefers `TranscodeSession.maxOffsetAvailable` when strictly positive (`> 0`),
/// falls back to `TranscodeSession.progress` (percentage) when absent, zero, or negative,
/// and returns `Some(0)` only if `maxOffsetAvailable == 0` with no valid progress fallback.
/// Returns `None` for Direct Play / unknown play methods or when neither source is available.
pub fn compute_buffered_secs_plex(
    play_method: &str,
    max_offset_available: Option<f64>,
    progress_pct: Option<f64>,
    position_secs: i64,
    duration_secs: i64,
) -> Option<i64> {
    if !supports_server_buffer_method(play_method) || duration_secs <= 0 {
        return None;
    }
    if let Some(max_offset) = max_offset_available.filter(|v| v.is_finite() && *v > 0.0) {
        let pos = position_secs.clamp(0, duration_secs);
        let remaining = (duration_secs - pos).max(0);
        let buffered_pos = max_offset.round() as i64;
        return Some((buffered_pos - pos).clamp(0, remaining));
    }
    if let Some(from_pct) =
        compute_buffered_secs_from_pct(play_method, progress_pct, position_secs, duration_secs)
    {
        return Some(from_pct);
    }
    if max_offset_available.is_some_and(|v| v.is_finite() && v == 0.0) {
        return Some(0);
    }
    None
}

#[cfg(test)]
mod buffer_ahead_tests {
    use super::*;

    #[test]
    fn jellyfin_emby_pct_buffer_computes_and_clamps() {
        // 74.2% of 3120s = 2315s; position 1890s => 425s buffered ahead
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(74.2), 1890, 3120),
            Some(425)
        );
        // DirectStream and allowlist variants support server-side remux buffer
        assert_eq!(
            compute_buffered_secs_from_pct("DirectStream", Some(50.0), 1000, 3000),
            Some(500)
        );
        assert_eq!(
            compute_buffered_secs_from_pct("transcoding", Some(50.0), 1000, 3000),
            Some(500)
        );
        assert_eq!(
            compute_buffered_secs_from_pct("direct_stream", Some(50.0), 1000, 3000),
            Some(500)
        );
        assert_eq!(
            compute_buffered_secs_from_pct("Direct Stream", Some(50.0), 1000, 3000),
            Some(500)
        );
        // Behind playhead clamps to 0
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(20.0), 1000, 2000),
            Some(0)
        );
        // Beyond 100% clamps to remaining duration
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(125.0), 2500, 3000),
            Some(500)
        );
        // DirectPlay never invents a buffer
        assert_eq!(
            compute_buffered_secs_from_pct("DirectPlay", Some(80.0), 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_from_pct("direct_play", Some(80.0), 1000, 3000),
            None
        );
        // Empty or unknown play methods never invent a buffer
        assert_eq!(
            compute_buffered_secs_from_pct("", Some(80.0), 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_from_pct("Unknown", Some(80.0), 1000, 3000),
            None
        );
        // Missing / invalid inputs return None
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", None, 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(f64::NAN), 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(-5.0), 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_from_pct("Transcode", Some(50.0), 0, 0),
            None
        );
    }

    #[test]
    fn plex_prefers_max_offset_available_then_falls_back_to_progress() {
        // Prefers maxOffsetAvailable over progress
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(1474.2), Some(80.0), 1340, 3480),
            Some(134)
        );
        // Clamps maxOffsetAvailable to remaining duration
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(5000.0), None, 3000, 3480),
            Some(480)
        );
        // Clamps behind-playhead maxOffsetAvailable to 0
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(1200.0), None, 1340, 3480),
            Some(0)
        );
        // Falls back to progress when maxOffsetAvailable is absent
        assert_eq!(
            compute_buffered_secs_plex("Transcode", None, Some(50.0), 1000, 3000),
            Some(500)
        );
        // maxOffsetAvailable == 0 falls back to progress when progress is valid
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(0.0), Some(50.0), 1000, 3000),
            Some(500)
        );
        // maxOffsetAvailable == 0 with no progress returns Some(0)
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(0.0), None, 1000, 3000),
            Some(0)
        );
        // Negative maxOffsetAvailable falls back to progress, or None if no progress
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(-1.0), Some(50.0), 1000, 3000),
            Some(500)
        );
        assert_eq!(
            compute_buffered_secs_plex("Transcode", Some(-1.0), None, 1000, 3000),
            None
        );
        // Plex DirectStream supports buffer ahead
        assert_eq!(
            compute_buffered_secs_plex("DirectStream", Some(1600.0), None, 1000, 3000),
            Some(600)
        );
        // DirectPlay and unknown play methods return None even with maxOffsetAvailable
        assert_eq!(
            compute_buffered_secs_plex("DirectPlay", Some(2000.0), Some(75.0), 1000, 3000),
            None
        );
        assert_eq!(
            compute_buffered_secs_plex("", Some(2000.0), Some(75.0), 1000, 3000),
            None
        );
        // Missing both returns None
        assert_eq!(
            compute_buffered_secs_plex("Transcode", None, None, 1000, 3000),
            None
        );
    }

    #[test]
    fn hardware_accel_classifier_rejects_software_sentinels() {
        for sw in [
            "",
            "  ",
            "none",
            "None",
            "software",
            "Software",
            "SW",
            "cpu",
            "CPU",
            "Software CPU",
            "unknown",
            " UNKNOWN ",
            "audio-only",
            " Audio-Only ",
            "audio only",
            " Audio Only ",
            "audio_only",
            "AUDIO_ONLY",
        ] {
            assert!(!is_hardware_accel(sw), "expected non-hardware for {sw:?}");
        }
        for ao in [
            "audio-only",
            " Audio-Only ",
            "audio only",
            " Audio Only ",
            "audio_only",
            "AUDIO_ONLY",
        ] {
            assert!(
                is_audio_only_hw_accel(ao),
                "expected audio-only sentinel for {ao:?}"
            );
        }
        for non_ao in ["", "software", "NVENC", "unknown"] {
            assert!(
                !is_audio_only_hw_accel(non_ao),
                "expected non-audio-only for {non_ao:?}"
            );
        }
        for hw in ["NVENC", "vaapi", "QSV", "VideoToolbox", "HW"] {
            assert!(is_hardware_accel(hw), "expected hardware for {hw:?}");
        }
    }

    #[test]
    fn image_codec_classifier_identifies_cover_art_codecs() {
        for img in [
            "mjpeg", "MJPEG", " mjpg ", "png", "PNG", "jpeg", "jpg", "JPG", "bmp", "gif", "webp",
            " WebP ",
        ] {
            assert!(is_image_codec(img), "expected image codec for {img:?}");
        }
        for non_img in [
            "", "  ", "hevc", "h264", "av1", "vp9", "mpeg4", "flac", "aac",
        ] {
            assert!(
                !is_image_codec(non_img),
                "expected non-image codec for {non_img:?}"
            );
        }
    }

    #[test]
    fn audio_like_item_type_classifier_matches_contract_17() {
        for audio_like in [
            "audio",
            "Audio",
            " AudioBook ",
            "track",
            "Podcast",
            "MusicVideo",
            "music_video",
            "music video",
        ] {
            assert!(
                is_audio_like_item_type(audio_like),
                "expected audio-like item type for {audio_like:?}"
            );
        }
        for not_audio_like in [
            "",
            "  ",
            "unknown",
            "Movie",
            "Episode",
            "Video",
            "LiveTV",
            "TvChannel",
            "Trailer",
            "Clip",
        ] {
            assert!(
                !is_audio_like_item_type(not_audio_like),
                "expected non-audio-like item type for {not_audio_like:?}"
            );
        }
    }

    #[test]
    fn additive_session_and_summary_fields_deserialize_with_defaults() {
        let session: ActiveStreamSession = serde_json::from_str(
            r#"{"sessionId":"s1","provider":"jellyfin","serverName":"srv","userId":"u1","userName":"alice","clientName":"Web","deviceName":"Chrome","deviceId":"d1","appVersion":"1.0","ipAddress":"10.0.0.1","isLan":true,"itemId":"i1","itemName":"Movie","itemType":"Movie","hasArtwork":false,"state":"playing","positionSecs":100,"durationSecs":1000,"progressPct":10.0,"playMethod":"DirectPlay","container":"MKV","videoCodec":"HEVC","videoResolution":"1080p","videoRange":"SDR","isVideoDirect":true,"audioCodec":"AAC","audioChannels":2,"audioLayout":"Stereo","isAudioDirect":true,"bitrateBps":5000000,"bandwidthMbps":5.0,"sessionDataBytes":0,"startedAt":"","supportsMediaControl":false,"supportsRemoteControl":false,"canSendMessage":false}"#,
        )
        .expect("legacy payload without new fields must deserialize");
        assert_eq!(session.buffered_secs, None);
        assert_eq!(session.transcode_throttled, None);
        assert_eq!(session.transcode_speed, None);
        assert!(!session.started_at_observed);

        let observed_json = serde_json::to_value(ActiveStreamSession {
            started_at_observed: true,
            ..session.clone()
        })
        .expect("serialize session");
        assert_eq!(observed_json["startedAtObserved"], serde_json::json!(true));
        let observed: ActiveStreamSession =
            serde_json::from_value(observed_json).expect("deserialize observed session");
        assert!(observed.started_at_observed);

        let summary: StreamingLiveSummary = serde_json::from_str(
            r#"{"activeStreams":1,"directPlayCount":1,"directStreamCount":0,"transcodeCount":0,"totalBitrateBps":5000000,"totalBandwidthMbps":5.0,"activeSessionBytes":0,"lanStreams":1,"wanStreams":0,"isDemoMode":false}"#,
        )
        .expect("legacy summary without hw/sw counts must deserialize");
        assert_eq!(summary.hw_transcode_count, 0);
        assert_eq!(summary.sw_transcode_count, 0);
    }
}
