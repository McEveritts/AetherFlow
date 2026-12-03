//! Typed provider cards, active playback, and session inspection and controls.
use super::common::*;
use super::types::*;
use crate::state::app;
use crate::tabs::contracts;
use crate::tabs::l10n::{
    fmt_label, fmt_time, tt, tt_with, Badge, ConfirmDialog, Drawer, EmptyState, Modal, Section,
};
use af_web_core::api::{api_url, percent_encode_header_component, ApiClient};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StreamingDemoRequest<'a> {
    action: &'a str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StreamingDemoResponse {
    message: String,
    demo_mode: bool,
    history_seeded: Option<u64>,
    predictions_seeded: Option<u64>,
}

pub(super) fn session_artwork_url(
    session: &PlaybackSession,
    servers: &[ProviderStatus],
) -> Option<String> {
    if !session.has_artwork {
        return None;
    }
    let item_id = session.artwork_item_id.trim();
    if item_id.is_empty()
        || item_id.len() > 128
        || item_id.contains("..")
        || item_id.contains('/')
        || item_id.contains('\\')
    {
        return None;
    }
    let provider = session.provider.trim().to_ascii_lowercase();
    if !matches!(provider.as_str(), "jellyfin" | "emby" | "plex") {
        return None;
    }
    let resolved_server_id = if !session.server_id.trim().is_empty() {
        session.server_id.trim().to_string()
    } else {
        let matching: Vec<&ProviderStatus> = servers
            .iter()
            .filter(|server| server.provider.eq_ignore_ascii_case(&provider))
            .collect();
        if matching.len() != 1 {
            return None;
        }
        let inferred = matching[0].server_id.trim();
        if inferred.is_empty() {
            return None;
        }
        inferred.to_string()
    };
    let encoded_item = percent_encode_header_component(item_id);
    let encoded_provider = percent_encode_header_component(&provider);
    let encoded_server = percent_encode_header_component(&resolved_server_id);
    Some(api_url(&format!(
        "/api/v1/auth/streaming/artwork/{encoded_item}?provider={encoded_provider}&serverId={encoded_server}"
    )))
}

pub(super) fn has_connected_live_provider(servers: &[ProviderStatus]) -> bool {
    servers.iter().any(|server| {
        matches!(
            server.provider.trim().to_ascii_lowercase().as_str(),
            "jellyfin" | "emby" | "plex"
        ) && server.status == "connected"
    })
}

pub(super) fn demo_controls_visible(
    is_admin: bool,
    servers: &[ProviderStatus],
    is_demo_mode: bool,
) -> bool {
    if !is_admin {
        return false;
    }
    is_demo_mode || !has_connected_live_provider(servers)
}

pub(super) fn demo_submission_block_reason(
    is_admin: bool,
    dashboard_loaded: bool,
    dashboard_has_error: bool,
    servers: &[ProviderStatus],
    is_demo_mode: bool,
    pending_action: &str,
) -> Option<&'static str> {
    if !is_admin {
        return Some("Administrator privileges are required to modify demo telemetry.");
    }
    if !dashboard_loaded || dashboard_has_error {
        return Some(
            "Live telemetry status is unavailable or failed to refresh; retry before changing demo mode.",
        );
    }
    match pending_action {
        "seed" => {
            if has_connected_live_provider(servers) {
                return Some(
                    "A live Jellyfin or Emby provider is connected; demo telemetry cannot be loaded.",
                );
            }
            if is_demo_mode {
                return Some("Demo telemetry is already active.");
            }
            None
        }
        "clear" => {
            if !is_demo_mode {
                return Some("Demo telemetry is no longer active.");
            }
            None
        }
        _ => Some("Unsupported demo telemetry action."),
    }
}

pub(super) fn demo_confirmation_phrase(action: &str) -> &'static str {
    if action == "clear" {
        "CLEAR"
    } else {
        "SEED"
    }
}

pub(super) fn demo_action_confirmed(action: &str, typed: &str) -> bool {
    matches!(action, "seed" | "clear") && typed.trim() == demo_confirmation_phrase(action)
}

/// Builds the card/drawer media-context tokens (`["Orbital Drift", "S2 E7"]` for episodes,
/// or the localized media type like `["Movie"]` / `["Audio"]` when no series metadata exists)
/// directly from structured fields without splitting display strings on `'·'` (FR4C-N6).
pub(super) fn session_media_context_parts(locale: &str, session: &PlaybackSession) -> Vec<String> {
    let mut parts = Vec::new();
    let series = session.series_name.trim();
    let season = session.season_number.trim();
    let episode = session.episode_number.trim();
    if !series.is_empty() {
        parts.push(series.to_string());
    }
    let has_season = !season.is_empty() && season != "0";
    let has_episode = !episode.is_empty() && episode != "0";
    if has_season && has_episode {
        parts.push(format!("S{season} E{episode}"));
    } else if has_season {
        parts.push(format!("S{season}"));
    } else if has_episode {
        parts.push(format!("E{episode}"));
    } else if series.is_empty() && !session.item_type.trim().is_empty() {
        parts.push(af_web_core::i18n::translate(
            locale,
            session.item_type.trim(),
        ));
    }
    parts
}

/// Builds the card/drawer media-context line (`Orbital Drift · S2 E7` for episodes,
/// or the localized media type like `Movie` / `Audio` when no series metadata exists).
#[cfg(test)]
pub(super) fn session_media_context(locale: &str, session: &PlaybackSession) -> String {
    session_media_context_parts(locale, session).join(" · ")
}

/// Builds the client/device/server origin tokens directly from structured fields
/// without splitting display strings on `'·'` (FR4C-N6).
pub(super) fn session_origin_tokens(session: &PlaybackSession) -> Vec<String> {
    let client_ver = match (session.client_name.trim(), session.app_version.trim()) {
        ("", "") => String::new(),
        (c, "") => c.to_string(),
        ("", v) => v.to_string(),
        (c, v) => format!("{c} {v}"),
    };
    [
        client_ver,
        session.device_name.trim().to_string(),
        session.server_name.trim().to_string(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect()
}

/// Builds structured series/episode subtitle tokens for the details drawer header
/// (`["Deep Relay", "S1 E4"]`) without splitting display strings on `'·'` (FR4-N5 / FR4C-N6).
pub(super) fn session_episode_subtitle_parts(row: &Value) -> Vec<String> {
    let series = text(row, "seriesName");
    let series = series.trim();
    let season = text(row, "seasonNumber");
    let season = season.trim();
    let episode = text(row, "episodeNumber");
    let episode = episode.trim();
    let mut parts = Vec::new();
    if !series.is_empty() {
        parts.push(series.to_string());
    }
    let has_season = !season.is_empty() && season != "0";
    let has_episode = !episode.is_empty() && episode != "0";
    if has_season && has_episode {
        parts.push(format!("S{season} E{episode}"));
    } else if has_season {
        parts.push(format!("S{season}"));
    } else if has_episode {
        parts.push(format!("E{episode}"));
    }
    parts
}

/// Builds a series/episode subtitle string for tests (`Deep Relay · S1 E4`).
#[cfg(test)]
pub(super) fn session_episode_subtitle(row: &Value) -> String {
    session_episode_subtitle_parts(row).join(" · ")
}

pub(super) fn is_transcode_method(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "transcode" | "transcoding"
    )
}

pub(super) fn play_method_token(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "directplay" | "direct_play" | "direct play" => "direct-play",
        "directstream" | "direct_stream" | "direct stream" => "direct-stream",
        "transcode" | "transcoding" => "transcode",
        _ => "other",
    }
}

pub(super) fn format_buffer_ahead(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return String::new();
    }
    let total = secs.round() as u64;
    if total >= 3600 {
        format!("+{}h {}m", total / 3600, (total % 3600) / 60)
    } else if total >= 60 {
        let m = total / 60;
        let s = total % 60;
        if s == 0 {
            format!("+{m}m")
        } else {
            format!("+{m}m {s:02}s")
        }
    } else {
        format!("+{total}s")
    }
}

pub(super) fn format_playback_clock(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return String::new();
    }
    let total = seconds.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Computes seconds buffered ahead of the playhead for transcode/direct-stream
/// sessions. Never invents a buffer for Direct Play, unknown methods, or missing telemetry.
pub(super) fn effective_buffered_secs(session: &PlaybackSession) -> Option<f64> {
    if !supports_server_buffer_method(&session.play_method) {
        return None;
    }
    let pos = session.position_secs.filter(|v| v.is_finite() && *v >= 0.0);
    let dur = session.duration_secs.filter(|v| v.is_finite() && *v > 0.0);
    let remaining = match (pos, dur) {
        (Some(p), Some(d)) => Some((d - p.clamp(0.0, d)).max(0.0)),
        _ => None,
    };
    if let Some(secs) = session.buffered_secs.filter(|v| v.is_finite() && *v >= 0.0) {
        return Some(match remaining {
            Some(rem) => secs.min(rem),
            None => secs,
        });
    }
    // Backward-compatible fallback for older peers that send transcodeProgressPct
    // without bufferedSecs.
    if let (Some(pct), Some(p), Some(d)) = (
        session
            .transcode_progress_pct
            .filter(|v| v.is_finite() && *v > 0.0),
        pos,
        dur,
    ) {
        let clamped_pct = pct.clamp(0.0, 100.0);
        let clamped_pos = p.clamp(0.0, d);
        let rem = (d - clamped_pos).max(0.0);
        let buffered_pos = (clamped_pct / 100.0) * d;
        return Some((buffered_pos - clamped_pos).clamp(0.0, rem));
    }
    None
}

/// Minimum visible buffer segment width (in 0..100 SVG units, >= ~6px even on mobile)
/// so short active buffers remain legible.
const MIN_BUFFER_SEGMENT_PCT: f64 = 2.0;

/// Returns `(playhead_pct, Option<(buffer_start_pct, buffer_width_pct)>)`.
pub(super) fn session_buffer_geometry(session: &PlaybackSession) -> (f64, Option<(f64, f64)>) {
    let playhead = session
        .progress_pct
        .filter(|v| v.is_finite())
        .or_else(|| {
            let p = session
                .position_secs
                .filter(|v| v.is_finite() && *v >= 0.0)?;
            let d = session
                .duration_secs
                .filter(|v| v.is_finite() && *v > 0.0)?;
            Some((p / d) * 100.0)
        })
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);

    let buffer_seg = effective_buffered_secs(session).and_then(|ahead| {
        let dur = session
            .duration_secs
            .filter(|v| v.is_finite() && *v > 0.0)?;
        if ahead <= 0.0 {
            return None;
        }
        let max_width = (100.0 - playhead).max(0.0);
        if max_width <= 0.0 {
            return None;
        }
        let raw_width = (ahead / dur) * 100.0;
        let width = raw_width.max(MIN_BUFFER_SEGMENT_PCT).min(max_width);
        (width > 0.0).then_some((playhead, width))
    });
    (playhead, buffer_seg)
}

/// Reports subtitle burn-in only when video is actually being transcoded
/// (`playMethod` is Transcode and `isVideoDirect != Some(true)`), or when an
/// explicit `SubtitleBurnIn` reason is present (OC3-F5).
pub(super) fn has_subtitle_burn_in_for(
    play_method: &str,
    is_video_direct: Option<bool>,
    reasons: &[String],
) -> bool {
    let has_explicit_burn_in = reasons.iter().any(|r| {
        let lower = r.trim().to_ascii_lowercase();
        lower == "subtitleburnin"
            || lower == "subtitle_burn_in"
            || lower == "subtitle burn-in"
            || lower.contains("burnin")
            || lower.contains("burn_in")
            || lower.contains("burn-in")
            || lower.contains("burn in")
    });
    if has_explicit_burn_in {
        return true;
    }
    if !is_transcode_method(play_method) || is_video_direct == Some(true) {
        return false;
    }
    reasons.iter().any(|r| {
        let lower = r.to_ascii_lowercase();
        lower.contains("subtitle") || lower.contains("burn")
    })
}

pub(super) fn has_subtitle_burn_in(session: &PlaybackSession) -> bool {
    has_subtitle_burn_in_for(
        &session.play_method,
        session.is_video_direct,
        &session.transcode_reasons,
    )
}

fn has_subtitle_burn_in_row(row: &Value) -> bool {
    let reasons: Vec<String> = match &row["transcodeReasons"] {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Value::String(joined) => joined.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    has_subtitle_burn_in_for(
        &text(row, "playMethod"),
        json_flag(&row["isVideoDirect"]),
        &reasons,
    )
}

pub(super) fn format_codec_pipeline(source: &str, target: &str, is_direct: Option<bool>) -> String {
    let src = codec_label(source);
    let tgt = codec_label(target);
    if src.is_empty() && tgt.is_empty() {
        return String::new();
    }
    if src.is_empty() {
        return tgt;
    }
    if !tgt.is_empty() && !tgt.eq_ignore_ascii_case(&src) && is_direct != Some(true) {
        format!("{src} → {tgt}")
    } else {
        src
    }
}

pub(super) fn format_container_pipeline(source: &str, target: &str) -> String {
    let src = source.trim().to_ascii_uppercase();
    let tgt = target.trim().to_ascii_uppercase();
    if src.is_empty() && tgt.is_empty() {
        return String::new();
    }
    if src.is_empty() {
        return tgt;
    }
    if !tgt.is_empty() && !tgt.eq_ignore_ascii_case(&src) {
        format!("{src} → {tgt}")
    } else {
        src
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TranscodeRateDisplay {
    /// Realtime speed multiplier (e.g. `4.2×`), displayed with the `"Encode {speed}"` label.
    Multiplier(String),
    /// Encoder framerate (e.g. `31 fps`), displayed with the `"Encode {fps}"` label.
    Fps(String),
}

/// Formats a transcode encoder framerate identically across live cards and the
/// details drawer (FS5): integer when >=10 fps, one decimal below 10 fps.
pub(super) fn format_transcode_fps(fps: f64) -> Option<String> {
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    let tenths = (fps * 10.0).round();
    if tenths <= 0.0 {
        return None;
    }
    if tenths >= 100.0 {
        Some(format!("{:.0} fps", fps.round()))
    } else {
        Some(format!("{:.1} fps", tenths / 10.0))
    }
}

/// Returns `(tooltip_key, display)` for the card meta row, filtering negative or
/// rounds-to-zero values, preferring multiplier speed over FPS, and ignoring
/// `transcodeFps` on Plex where older peers reported speed in that field (OR6/F12/FS5).
pub(super) fn format_transcode_speed(
    session: &PlaybackSession,
) -> Option<(&'static str, TranscodeRateDisplay)> {
    session
        .transcode_speed
        .filter(|v| v.is_finite() && (*v * 10.0).round() > 0.0)
        .map(|spd| {
            (
                "Transcode speed",
                TranscodeRateDisplay::Multiplier(format!("{spd:.1}×")),
            )
        })
        .or_else(|| {
            if session.provider.trim().eq_ignore_ascii_case("plex") {
                return None;
            }
            session
                .transcode_fps
                .and_then(format_transcode_fps)
                .map(|fps| ("Transcode FPS", TranscodeRateDisplay::Fps(fps)))
        })
}

/// Normalizes whole-number floats (e.g. `16401000000.0`, `425.0`) back to JSON integers
/// so tooltips and "Full playback metadata" never show `.0` artefacts (FC11).
pub(super) fn clean_json_integers(value: &Value) -> Value {
    match value {
        Value::Number(n) => {
            if n.as_i64().is_some() || n.as_u64().is_some() {
                Value::Number(n.clone())
            } else if let Some(f) = n.as_f64() {
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= i64::MIN as f64
                    && f < -(i64::MIN as f64)
                {
                    Value::Number((f as i64).into())
                } else {
                    Value::Number(n.clone())
                }
            } else {
                Value::Number(n.clone())
            }
        }
        Value::Array(items) => Value::Array(items.iter().map(clean_json_integers).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), clean_json_integers(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Formats a raw JSON value for hover tooltips without `.0` float artefacts (FC11).
pub(super) fn format_tooltip_raw_value(stored: &Value) -> String {
    match stored {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= i64::MIN as f64
                    && f < -(i64::MIN as f64)
                {
                    (f as i64).to_string()
                } else {
                    n.to_string()
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

pub(super) fn find_raw_live_session(
    raw_dashboard: &Value,
    provider: &str,
    session_id: &str,
) -> Option<Value> {
    if session_id.trim().is_empty() {
        return None;
    }
    raw_dashboard["activeSessions"]
        .as_array()?
        .iter()
        .find(|item| text(item, "sessionId") == session_id && text(item, "provider") == provider)
        .cloned()
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ResolvedDrawerSession {
    pub raw_row: Value,
    pub session: PlaybackSession,
    pub is_ended: bool,
}

/// Resolves the live raw JSON row, decoded `PlaybackSession`, and ended flag for
/// an open details drawer (NR4/FC2/OR15/NC3-5). When a live session disappears
/// from `active_sessions`, preserves the last-seen live row instead of reverting
/// to the click-time snapshot, and marks `is_ended = true` so controls disable.
pub(super) fn resolve_drawer_state(
    snapshot: &Value,
    raw_dashboard: &Value,
    active_sessions: &[PlaybackSession],
    last_seen_raw: Option<&(String, String, Value)>,
    last_seen_live: Option<&(String, String, PlaybackSession)>,
) -> ResolvedDrawerSession {
    let provider = text(snapshot, "provider");
    let sid = text(snapshot, "sessionId");
    if sid.trim().is_empty() {
        return ResolvedDrawerSession {
            raw_row: snapshot.clone(),
            session: contracts::decode::<PlaybackSession>(snapshot),
            is_ended: false,
        };
    }
    let cached_raw = last_seen_raw
        .filter(|(p, id, _)| *p == provider && *id == sid)
        .map(|(_, _, v)| v.clone());
    let cached_live = last_seen_live
        .filter(|(p, id, _)| *p == provider && *id == sid)
        .map(|(_, _, s)| s.clone());

    let raw_live = find_raw_live_session(raw_dashboard, &provider, &sid);
    let decoded_live = active_sessions
        .iter()
        .find(|s| s.session_id == sid && s.provider == provider)
        .cloned();

    if let Some(live) = decoded_live {
        let raw_row = raw_live.or(cached_raw).unwrap_or_else(|| snapshot.clone());
        return ResolvedDrawerSession {
            raw_row,
            session: live,
            is_ended: false,
        };
    }

    if let Some(raw_row) = raw_live {
        let session = contracts::decode::<PlaybackSession>(&raw_row);
        return ResolvedDrawerSession {
            raw_row,
            session,
            is_ended: false,
        };
    }

    let raw_row = cached_raw.unwrap_or_else(|| snapshot.clone());
    let session = cached_live.unwrap_or_else(|| contracts::decode::<PlaybackSession>(&raw_row));
    let is_ended = !raw_dashboard.is_null();
    ResolvedDrawerSession {
        raw_row,
        session,
        is_ended,
    }
}

/// Resolves the live raw JSON row for an open drawer when the session is still active,
/// falling back to the captured snapshot when the session ends or for history rows (NR4/FC2/OR15).
#[cfg(test)]
pub(super) fn resolve_drawer_raw_row(snapshot: &Value, raw_dashboard: &Value) -> Value {
    let provider = text(snapshot, "provider");
    let sid = text(snapshot, "sessionId");
    find_raw_live_session(raw_dashboard, &provider, &sid).unwrap_or_else(|| snapshot.clone())
}

/// Resolves the live decoded `PlaybackSession` for drawer controls (Pause/Resume/Stop/Message)
/// by `(provider, sessionId)` when still active, with the snapshot as fallback (NR4/FC2).
#[cfg(test)]
pub(super) fn resolve_drawer_session(
    snapshot: &Value,
    active_sessions: &[PlaybackSession],
) -> PlaybackSession {
    let provider = text(snapshot, "provider");
    let sid = text(snapshot, "sessionId");
    if !sid.trim().is_empty() {
        if let Some(live) = active_sessions
            .iter()
            .find(|s| s.session_id == sid && s.provider == provider)
        {
            return live.clone();
        }
    }
    contracts::decode::<PlaybackSession>(snapshot)
}

/// Returns the stream rate for the card meta row in a consistent slot even when paused.
pub(super) fn session_card_rate(session: &PlaybackSession) -> Option<String> {
    session
        .bandwidth_mbps
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| format!("{v:.1} Mbps"))
        .or_else(|| {
            session
                .bitrate_bps
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(bitrate)
        })
}

/// Combines audio layout and channel count into one readable value (`Stereo (2ch)`, `7.1 Atmos`, `6ch`).
pub(super) fn format_audio_layout(layout: &str, channels: &str) -> String {
    let layout = layout.trim();
    let ch = channels.trim();
    let has_ch = !ch.is_empty() && ch != "0";
    if !layout.is_empty() {
        let lower = layout.to_ascii_lowercase();
        let mentions_channels = lower.contains('.')
            || lower.contains("ch")
            || (has_ch && lower.contains(&ch.to_ascii_lowercase()));
        if has_ch && !mentions_channels && ch.chars().all(|c| c.is_ascii_digit()) {
            format!("{layout} ({ch}ch)")
        } else {
            layout.to_string()
        }
    } else if has_ch {
        if ch.chars().all(|c| c.is_ascii_digit()) {
            format!("{ch}ch")
        } else {
            ch.to_string()
        }
    } else {
        String::new()
    }
}

pub(super) fn active_sessions_grid_class() -> &'static str {
    "af-hairline-grid af-sessions-grid empty:hidden"
}

fn session_state_label(context: crate::state::AppContext, state: &str) -> (&'static str, String) {
    match state.trim().to_ascii_lowercase().as_str() {
        "playing" => ("playing", tt(context, "Playing")),
        "paused" => ("paused", tt(context, "Paused")),
        "buffering" => ("buffering", tt(context, "Buffering")),
        "ended" => ("ended", tt(context, "Ended")),
        "" => ("other", tt(context, "Unrecorded")),
        _ => ("other", value_label(context, state)),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct LiveSummaryStats {
    pub active_count: usize,
    pub playing_count: usize,
    pub paused_count: usize,
    pub buffering_count: usize,
    pub direct_play: i64,
    pub direct_stream: i64,
    pub transcode: i64,
    pub total_bandwidth_mbps: Option<f64>,
    pub active_session_bytes: Option<f64>,
    pub lan_streams: Option<i64>,
    pub wan_streams: Option<i64>,
    pub hw_transcodes: i64,
    pub sw_transcodes: i64,
    pub audio_only_transcodes: i64,
    pub hw_engines: Vec<String>,
    pub hw_named_count: i64,
    pub hw_generic_count: i64,
    pub updated_at: String,
}

pub(super) fn compute_live_summary_stats(dashboard: &Dashboard) -> LiveSummaryStats {
    let sessions = &dashboard.active_sessions;
    let s = &dashboard.live_summary;

    let mut playing_count = 0usize;
    let mut paused_count = 0usize;
    let mut buffering_count = 0usize;
    let mut dp_fallback = 0i64;
    let mut ds_fallback = 0i64;
    let mut tc_fallback = 0i64;
    let mut lan_fallback = 0i64;
    let mut wan_fallback = 0i64;
    let mut any_lan_known = false;
    let mut hw_fallback = 0i64;
    let mut sw_fallback = 0i64;
    let mut audio_only_transcodes = 0i64;
    let mut bytes_fallback = 0.0f64;
    let mut bw_fallback = 0.0f64;
    let mut any_bw_known = false;
    let mut hw_engines: Vec<String> = Vec::new();
    let mut hw_named_count = 0i64;
    let mut hw_generic_count = 0i64;

    for sess in sessions {
        match sess.state.trim().to_ascii_lowercase().as_str() {
            "playing" => playing_count += 1,
            "paused" => paused_count += 1,
            "buffering" => buffering_count += 1,
            _ => {}
        }
        match sess.play_method.trim().to_ascii_lowercase().as_str() {
            "transcode" | "transcoding" => {
                tc_fallback += 1;
                match hw_accel_display(&sess.play_method, &sess.hw_accel, sess.is_video_direct) {
                    HwDisplay::Hardware(engine) => {
                        hw_fallback += 1;
                        if engine.eq_ignore_ascii_case("HW") {
                            hw_generic_count += 1;
                        } else {
                            hw_named_count += 1;
                            if !hw_engines.contains(&engine) {
                                hw_engines.push(engine);
                            }
                        }
                    }
                    HwDisplay::Software => {
                        sw_fallback += 1;
                    }
                    HwDisplay::AudioOnly => {
                        audio_only_transcodes += 1;
                    }
                    HwDisplay::None => {}
                }
            }
            "directstream" | "direct_stream" | "direct stream" => ds_fallback += 1,
            _ => dp_fallback += 1,
        }
        if let Some(is_lan) = sess.is_lan {
            any_lan_known = true;
            if is_lan {
                lan_fallback += 1;
            } else {
                wan_fallback += 1;
            }
        }
        if let Some(b) = sess
            .session_data_bytes
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            bytes_fallback += b;
        }
        if let Ok(bw) = sess.bandwidth_mbps.trim().parse::<f64>() {
            if bw.is_finite() && bw >= 0.0 {
                any_bw_known = true;
                bw_fallback += bw;
            }
        }
    }

    let direct_play = s
        .direct_play
        .map(|v| v.round() as i64)
        .unwrap_or(dp_fallback);
    let direct_stream = s
        .direct_stream
        .map(|v| v.round() as i64)
        .unwrap_or(ds_fallback);
    let transcode = s.transcode.map(|v| v.round() as i64).unwrap_or(tc_fallback);

    let (lan_streams, wan_streams) = match (s.lan_streams, s.wan_streams) {
        (Some(l), Some(w)) => (Some(l.round() as i64), Some(w.round() as i64)),
        _ if any_lan_known => (Some(lan_fallback), Some(wan_fallback)),
        _ => (None, None),
    };

    // NC4-6 + NC5-4: prefer frontend fallback counts when an older peer omits counts,
    // over-counts audio-only transcodes inside hw/sw (hw + sw + audio_only > transcode),
    // or under-counts hw/sw while the visible sessions account for all transcodes.
    let (hw_transcodes, sw_transcodes) = match (s.hw_transcode_count, s.sw_transcode_count) {
        (Some(hw), Some(sw)) => {
            let srv_hw = hw.round().max(0.0) as i64;
            let srv_sw = sw.round().max(0.0) as i64;
            let server_total = srv_hw.saturating_add(srv_sw);
            let reconciled_total = server_total.saturating_add(audio_only_transcodes);
            let exceeds_transcode = reconciled_total > transcode;
            let missing_when_active =
                transcode > 0 && server_total == 0 && audio_only_transcodes == 0;
            let undercounts_visible =
                reconciled_total < transcode && tc_fallback >= transcode && tc_fallback > 0;
            if exceeds_transcode || missing_when_active || undercounts_visible {
                (hw_fallback, sw_fallback)
            } else {
                (srv_hw, srv_sw)
            }
        }
        _ => (hw_fallback, sw_fallback),
    };

    let active_session_bytes = s
        .active_session_bytes
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| (bytes_fallback > 0.0).then_some(bytes_fallback));

    let total_bandwidth_mbps = s
        .total_bandwidth_mbps
        .filter(|v| v.is_finite() && *v >= 0.0)
        .or_else(|| any_bw_known.then_some(bw_fallback));

    let updated_at = if s.updated_at.trim().is_empty() {
        dashboard.updated_at.clone()
    } else {
        s.updated_at.clone()
    };

    LiveSummaryStats {
        active_count: sessions.len(),
        playing_count,
        paused_count,
        buffering_count,
        direct_play,
        direct_stream,
        transcode,
        total_bandwidth_mbps,
        active_session_bytes,
        lan_streams,
        wan_streams,
        hw_transcodes,
        sw_transcodes,
        audio_only_transcodes,
        hw_engines,
        hw_named_count,
        hw_generic_count,
        updated_at,
    }
}

/// Formats the headline for the Transcode engine summary tile (FR5-N4):
/// `"None"` when no transcodes are active, otherwise `"{hw} HW / {sw} SW"`
/// (including `"0 HW / 0 SW"` when all transcodes are audio-only, paired with `"N audio-only"`).
pub(super) fn format_transcode_engine_headline(
    context: crate::state::AppContext,
    st: &LiveSummaryStats,
) -> String {
    if st.transcode == 0 {
        tt(context, "None")
    } else {
        tt_with(
            context,
            "{hw} HW / {sw} SW",
            &[
                ("hw", &st.hw_transcodes.to_string()),
                ("sw", &st.sw_transcodes.to_string()),
            ],
        )
    }
}

/// Formats the reconciled sub-line tokens for the Transcode engine summary tile
/// (FR4-N2 / FR4C-N5 / NC4-6 / NC5-4), e.g. `["NVENC + 1 other HW", "1 Software CPU", "1 audio-only"]`.
pub(super) fn format_transcode_engine_sub_parts(
    context: crate::state::AppContext,
    st: &LiveSummaryStats,
) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    if st.transcode == 0 {
        parts.push(tt(context, "No active transcodes"));
        return parts;
    }
    if st.hw_transcodes > 0 && !st.hw_engines.is_empty() {
        let named = st.hw_engines.join(", ");
        let other_hw = st
            .hw_generic_count
            .max(st.hw_transcodes.saturating_sub(st.hw_named_count));
        if other_hw > 0 {
            parts.push(tt_with(
                context,
                "{engines} + {count} other HW",
                &[("engines", &named), ("count", &other_hw.to_string())],
            ));
        } else {
            parts.push(named);
        }
    } else if st.hw_transcodes > 0 {
        parts.push(tt_with(
            context,
            "{count} HW",
            &[("count", &st.hw_transcodes.to_string())],
        ));
    }
    if st.sw_transcodes > 0 {
        parts.push(tt_with(
            context,
            "{count} Software CPU",
            &[("count", &st.sw_transcodes.to_string())],
        ));
    }
    if st.audio_only_transcodes > 0 {
        parts.push(tt_with(
            context,
            "{count} audio-only",
            &[("count", &st.audio_only_transcodes.to_string())],
        ));
    }
    parts
}

/// Memoizes the resolved artwork URL for a live session so position/progress polls
/// do not invalidate artwork state (OR12 / NC3-1).
pub(super) fn session_artwork_memo(
    context: crate::state::AppContext,
    session: Memo<PlaybackSession>,
    servers: Signal<Vec<ProviderStatus>>,
) -> Memo<Option<String>> {
    Memo::new(move |_| {
        context.active_server_id.track();
        session.with(|s| servers.with(|list| session_artwork_url(s, list)))
    })
}

/// Tracks ONLY `artwork_url` and `artwork_failed` so the artwork DOM branch never
/// remounts `<img>` on 5-second session polls (NC3-1).
pub(super) fn artwork_branch_state(
    artwork_url: Memo<Option<String>>,
    artwork_failed: RwSignal<bool>,
) -> Memo<Option<String>> {
    Memo::new(move |_| {
        if artwork_failed.get() {
            None
        } else {
            artwork_url.get()
        }
    })
}

/// Resets `artwork_failed` when `artwork_url` changes (used by `LiveSession`'s Effect and tests).
pub(super) fn reset_artwork_failure_on_url_change(
    artwork_url: Memo<Option<String>>,
    artwork_failed: RwSignal<bool>,
) {
    artwork_url.track();
    if artwork_failed.get_untracked() {
        artwork_failed.set(false);
    }
}

/// Builds the reactive artwork branch closure used by `LiveSession` (NC3-1 / OC4-11 / NC4-8).
/// Both `LiveSession` and unit tests call this function directly, guaranteeing the branch
/// tracks ONLY `artwork_state` and never `session`.
pub(super) fn build_artwork_branch<V, FImg, FFall>(
    artwork_state: Memo<Option<String>>,
    render_image: FImg,
    render_fallback: FFall,
) -> impl Fn() -> V + Send + Sync + 'static
where
    FImg: Fn(String) -> V + Send + Sync + 'static,
    FFall: Fn() -> V + Send + Sync + 'static,
{
    move || match artwork_state.get() {
        Some(url) => render_image(url),
        None => render_fallback(),
    }
}

/// Closes the Stop confirmation dialog whenever the drawer closes or the session ends
/// (FR4C-F2 / OC4-3 / NC4-4). Returns `true` when an open Stop dialog was dismissed
/// because the session ended while the drawer stayed open (OC5-8).
pub(super) fn sync_stop_confirm_open(
    drawer_open: bool,
    is_ended: bool,
    stop_confirm: RwSignal<bool>,
) -> bool {
    if (!drawer_open || is_ended) && stop_confirm.get_untracked() {
        stop_confirm.set(false);
        return drawer_open && is_ended;
    }
    false
}

/// Early-return guard for `StreamingDetails` commands when a session has ended:
/// dismisses any open Stop confirmation dialog and returns `true` to abort dispatch.
pub(super) fn block_command_if_ended(is_ended: bool, stop_confirm: RwSignal<bool>) -> bool {
    if is_ended {
        if stop_confirm.get_untracked() {
            stop_confirm.set(false);
        }
        return true;
    }
    false
}

/// Memoizes the cleaned pretty-printed JSON for "Full playback metadata" so `<pre>`
/// keeps text selection across polls when content is unchanged (FC3-N5), while
/// redacting `ipAddress` and `deviceId` for non-admin viewers (NC5-5).
pub(super) fn formatted_metadata_memo(
    context: crate::state::AppContext,
    active_row: Memo<Value>,
) -> Memo<String> {
    Memo::new(move |_| {
        let is_admin = context.is_admin();
        active_row.with(|row| {
            let mut cleaned = clean_json_integers(row);
            if !is_admin {
                if let Value::Object(map) = &mut cleaned {
                    map.remove("ipAddress");
                    map.remove("deviceId");
                    map.remove("ip_address");
                    map.remove("device_id");
                }
            }
            serde_json::to_string_pretty(&cleaned).unwrap_or_default()
        })
    })
}

/// Cover-art image codecs that must never be mistaken for real video streams (Contract 17).
fn is_image_codec(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "mjpeg" | "mjpg" | "png" | "jpeg" | "jpg" | "bmp" | "gif" | "webp"
    )
}

/// Returns `true` when a session carries a video stream rather than being audio-only
/// (Contract 17: OC6-1 / FC6-F1 / NC6-1 / NC6-5 / OC6-5 / FC7-2 / OC7-5).
/// - Audio-like item types (`audio`, `audiobook`, `track`, `podcast`, `musicvideo`) have video
///   only when `videoCodec` is a non-image codec or `targetVideoCodec` is non-empty (non-image).
///   Resolution, fps, and `videoRange` do not count because cover art can produce them.
/// - Known video item types (anything non-empty, not `unknown`, and not audio-like) always have
///   video, even when metadata is sparse.
/// - Unknown or empty item types have video when a non-image codec or non-image target codec is
///   present, or when a resolution or positive framerate is present and `videoCodec` is not an
///   image codec (an image codec plus cover-art dimensions/fps is NOT video).
/// - `videoRange` alone is never video evidence.
pub(super) fn session_has_video_fields(
    item_type: &str,
    video_codec: &str,
    target_video_codec: &str,
    video_resolution: &str,
    video_framerate: Option<f64>,
) -> bool {
    let trimmed_video_codec = video_codec.trim();
    let video_codec_is_image =
        !trimmed_video_codec.is_empty() && is_image_codec(trimmed_video_codec);
    let has_video_codec = !trimmed_video_codec.is_empty() && !video_codec_is_image;
    let has_target_video_codec = {
        let trimmed = target_video_codec.trim();
        !trimmed.is_empty() && !is_image_codec(trimmed)
    };
    let kind = item_type.trim().to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "audio" | "audiobook" | "track" | "podcast" | "musicvideo" | "music_video" | "music video"
    ) {
        return has_video_codec || has_target_video_codec;
    }
    if !kind.is_empty() && kind != "unknown" {
        return true;
    }
    if has_video_codec || has_target_video_codec {
        return true;
    }
    if video_codec_is_image {
        return false;
    }
    let res = resolution_label(video_resolution);
    let has_res = !res.is_empty()
        && !res.eq_ignore_ascii_case("Audio only")
        && !res.eq_ignore_ascii_case("Unknown");
    let has_fps = video_framerate.is_some_and(|v| v.is_finite() && v > 0.0);
    has_res || has_fps
}

pub(super) fn session_has_video(session: &PlaybackSession) -> bool {
    session_has_video_fields(
        &session.item_type,
        &session.video_codec,
        &session.target_video_codec,
        &session.video_resolution,
        session.video_framerate,
    )
}

pub(super) fn row_has_video(row: &Value) -> bool {
    let fps = row["videoFramerate"]
        .as_f64()
        .or_else(|| text(row, "videoFramerate").trim().parse::<f64>().ok());
    session_has_video_fields(
        &text(row, "itemType"),
        &text(row, "videoCodec"),
        &text(row, "targetVideoCodec"),
        &text(row, "videoResolution"),
        fps,
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionCardMediaTokens {
    pub has_video: bool,
    pub video_tokens: Vec<(String, bool)>,
    pub audio_container: Option<String>,
    pub audio_tokens: Vec<(String, bool)>,
}

/// Builds the video/audio fact tokens for a live session card (FR5-N1 / OC5-1 / FC5-F2 / FR6-N2).
/// When `!has_video`, `video_tokens` is empty and any container pipeline moves to
/// `audio_container` at the front of the AUDIO row (deduplicated when identical to the audio
/// codec pipeline, e.g. `FLAC → AAC`), where it is rendered with a visible muted Container label.
pub(super) fn session_card_media_tokens(s: &PlaybackSession) -> SessionCardMediaTokens {
    let has_video = session_has_video(s);
    let container_pipe = format_container_pipeline(&s.container, &s.target_container);
    let video_tokens: Vec<(String, bool)> = if has_video {
        let video_codec =
            format_codec_pipeline(&s.video_codec, &s.target_video_codec, s.is_video_direct);
        let fps_str = s
            .video_framerate
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| format!("{v:.2} fps"))
            .unwrap_or_default();
        let video_res = resolution_label(&s.video_resolution);
        [
            (video_res, true),
            (s.video_range.trim().to_string(), false),
            (video_codec, true),
            (fps_str, true),
            (container_pipe.clone(), true),
        ]
        .into_iter()
        .filter(|(p, _)| !p.is_empty())
        .collect()
    } else {
        Vec::new()
    };

    let audio_codec =
        format_codec_pipeline(&s.audio_codec, &s.target_audio_codec, s.is_audio_direct);
    let audio_layout = format_audio_layout(&s.audio_layout, &s.audio_channels);
    let audio_container = (!has_video
        && !container_pipe.is_empty()
        && !container_pipe.eq_ignore_ascii_case(&audio_codec))
    .then_some(container_pipe);
    let audio_tokens = [
        (audio_codec, true),
        (audio_layout, true),
        (s.audio_language.trim().to_string(), true),
    ]
    .into_iter()
    .filter(|(p, _)| !p.is_empty())
    .collect();

    SessionCardMediaTokens {
        has_video,
        video_tokens,
        audio_container,
        audio_tokens,
    }
}

#[component]
fn LiveSession(
    session: Memo<PlaybackSession>,
    raw_dashboard: RwSignal<Value>,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let artwork_url = session_artwork_memo(context, session, servers);
    let artwork_failed = RwSignal::new(false);
    Effect::new(move |_| {
        reset_artwork_failure_on_url_change(artwork_url, artwork_failed);
    });
    let artwork_state = artwork_branch_state(artwork_url, artwork_failed);
    let artwork_view = build_artwork_branch(
        artwork_state,
        move |url| {
            view! {
                <img
                    src=url
                    alt=move || session.with(|s| display(context, &s.item_name))
                    class="w-full h-full object-cover"
                    on:error=move |_| artwork_failed.set(true)
                />
            }
            .into_any()
        },
        move || {
            view! {
                <span
                    role="img"
                    aria-label=move || {
                        let item_name = session.with(|s| display(context, &s.item_name));
                        tt_with(
                            context,
                            "Artwork unavailable for {item}",
                            &[("item", &item_name)],
                        )
                    }
                    class="text-xs text-slate-400 px-1 text-center"
                >
                    {move || {
                        let kind = session.with(|s| s.item_type.clone());
                        if kind.eq_ignore_ascii_case("Audio") {
                            tt(context, "Audio")
                        } else {
                            tt(context, "Media")
                        }
                    }}
                </span>
            }
            .into_any()
        },
    );
    let tile_class = move || {
        session.with(|s| {
            if s.state.trim().eq_ignore_ascii_case("paused") {
                "af-session-card af-session-paused"
            } else {
                "af-session-card"
            }
        })
    };
    view! {
        <article data-testid="live-session-card" class=tile_class>
            <div class="af-session-card-inner">
                <div class="af-session-header flex items-start gap-3">
                    <div class="af-thumb w-16 h-24 shrink-0 flex items-center justify-center">
                        {artwork_view}
                    </div>
                    <div class="flex-1 min-w-0 space-y-1">
                        <div class="af-session-head">
                            <h3
                                class="af-item-title min-w-0 line-clamp-2 break-words"
                                title=move || session.with(|s| s.item_name.trim().to_string())
                            >
                                {move || {
                                    session.with(|s| {
                                        let base = display(context, &s.item_name);
                                        let year = s.production_year.trim();
                                        let show_year = !year.is_empty()
                                            && year != "0"
                                            && s.series_name.trim().is_empty()
                                            && !base.contains(year);
                                        view! {
                                            <span>{base}</span>
                                            {show_year.then(|| view! {
                                                <span class="text-xs font-normal text-slate-400 ml-1.5 tabular-nums">
                                                    {format!("({year})")}
                                                </span>
                                            })}
                                        }
                                    })
                                }}
                            </h3>
                            <div class="af-session-chips">
                                {move || {
                                    let (state_token, label) = session.with(|s| session_state_label(context, &s.state));
                                    let icon = match state_token {
                                        "playing" => view! {
                                            <svg viewBox="0 0 10 10" class="af-session-state-icon" aria-hidden="true">
                                                <polygon points="2,1 9,5 2,9" fill="currentColor" />
                                            </svg>
                                        }
                                        .into_any(),
                                        "paused" => view! {
                                            <svg viewBox="0 0 10 10" class="af-session-state-icon" aria-hidden="true">
                                                <rect x="2" y="1.5" width="2.2" height="7" fill="currentColor" />
                                                <rect x="5.8" y="1.5" width="2.2" height="7" fill="currentColor" />
                                            </svg>
                                        }
                                        .into_any(),
                                        "buffering" => view! {
                                            <svg viewBox="0 0 10 10" class="af-session-state-icon" aria-hidden="true">
                                                <circle cx="5" cy="5" r="3.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-dasharray="14 6" />
                                            </svg>
                                        }
                                        .into_any(),
                                        _ => ().into_any(),
                                    };
                                    view! {
                                        <span
                                            data-testid="session-state"
                                            class="af-session-state"
                                            data-state=state_token
                                        >
                                            {icon}
                                            {label}
                                        </span>
                                    }
                                }}
                                {move || {
                                    let (method_token, method) = session.with(|s| {
                                        (
                                            play_method_token(&s.play_method),
                                            play_method_label(context, &s.play_method),
                                        )
                                    });
                                    (!method.is_empty()).then(|| view! {
                                        <span class="af-method-badge" data-method=method_token>
                                            {method}
                                        </span>
                                    })
                                }}
                            </div>
                        </div>
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            session.with(|s| {
                                let user = if s.user_name.trim().is_empty() {
                                    tt(context, "Unrecorded")
                                } else {
                                    s.user_name.trim().to_string()
                                };
                                let user_title = user.clone();
                                let media_parts = session_media_context_parts(&locale, s);
                                let media_type_raw = s.item_type.trim().to_string();
                                let net_pill = s.is_lan.map(|is_lan| {
                                    if is_lan {
                                        ("lan", tt(context, "LAN"))
                                    } else {
                                        ("wan", tt(context, "WAN"))
                                    }
                                });
                                view! {
                                    <div class="af-fact-dd text-xs text-slate-400">
                                        <div class="af-fact-line items-center">
                                            <span class="af-fact-token">
                                                <span
                                                    data-testid="session-user"
                                                    class="truncate min-w-0 text-sm font-medium text-[var(--af-fg-primary)]"
                                                    title=user_title
                                                >
                                                    {user}
                                                </span>
                                            </span>
                                            {(!media_parts.is_empty()).then(|| view! {
                                                <span
                                                    data-testid="session-media-type"
                                                    data-media-type=media_type_raw
                                                    class="af-fact-group text-sm"
                                                >
                                                    {media_parts
                                                        .into_iter()
                                                        .map(|part| view! {
                                                            <span class="af-fact-token af-fact-token-wrap">
                                                                {part}
                                                            </span>
                                                        })
                                                        .collect_view()}
                                                </span>
                                            })}
                                            {net_pill.map(|(net_token, net)| view! {
                                                <span class="af-fact-token-plain">
                                                    <span class="af-net-pill" data-net=net_token>{net}</span>
                                                </span>
                                            })}
                                        </div>
                                    </div>
                                }
                            })
                        }}
                        {move || {
                            let origin_parts = session.with(session_origin_tokens);
                            let origin_title = origin_parts.join(" · ");
                            (!origin_parts.is_empty()).then(|| view! {
                                <div
                                    class="af-origin-dd text-xs text-slate-400"
                                    title=origin_title
                                >
                                    <div class="af-origin-line">
                                        {origin_parts
                                            .into_iter()
                                            .map(|part| view! {
                                                <span class="af-origin-token">
                                                    <span class="af-fact-token-text">{part}</span>
                                                </span>
                                            })
                                            .collect_view()}
                                    </div>
                                </div>
                            })
                        }}
                    </div>
                </div>
                <div class="space-y-1.5 min-w-0">
                {move || {
                    session.with(|s| {
                        let (playhead, buffer_seg) = session_buffer_geometry(s);
                        let buffered = effective_buffered_secs(s);
                        let is_paused_or_buf = matches!(
                            s.state.trim().to_ascii_lowercase().as_str(),
                            "paused" | "buffering"
                        );
                        let play_cls = if is_paused_or_buf {
                            "af-meter-paused"
                        } else {
                            "af-meter-play"
                        };
                        let progress_str = format!("{playhead:.0}");
                        let aria = match buffered {
                            Some(secs) => tt_with(
                                context,
                                "Playback progress: {progress}%, buffered ahead {buffer}",
                                &[
                                    ("progress", &progress_str),
                                    ("buffer", &format_buffer_ahead(secs)),
                                ],
                            ),
                            None => tt_with(
                                context,
                                "Playback progress: {progress}%",
                                &[("progress", &progress_str)],
                            ),
                        };
                        let title_attr = aria.clone();
                        view! {
                            <div
                                role="progressbar"
                                aria-valuemin="0"
                                aria-valuemax="100"
                                aria-valuenow=progress_str
                                aria-label=aria
                                title=title_attr
                                class="af-meter-wrap"
                            >
                                <svg
                                    viewBox="0 0 100 6"
                                    preserveAspectRatio="none"
                                    class="af-meter h-1.5"
                                    aria-hidden="true"
                                >
                                    {buffer_seg.map(|(bx, bw)| view! {
                                        <rect
                                            x=format!("{bx:.2}")
                                            y="0"
                                            width=format!("{bw:.2}")
                                            height="6"
                                            class="af-meter-buffer"
                                        />
                                    })}
                                    <rect
                                        x="0"
                                        y="0"
                                        width=format!("{playhead:.2}")
                                        height="6"
                                        class=play_cls
                                    />
                                    {(playhead > 0.0 && playhead < 100.0 && buffer_seg.is_some()).then(|| {
                                        let gx = format!("{playhead:.2}");
                                        view! {
                                            <line
                                                x1=gx.clone()
                                                y1="0"
                                                x2=gx
                                                y2="6"
                                                vector-effect="non-scaling-stroke"
                                                shape-rendering="crispEdges"
                                                class="af-meter-gap"
                                            />
                                        }
                                    })}
                                </svg>
                            </div>
                        }
                    })
                }}
                {move || {
                    session.with(|s| {
                        let pos = s.position_secs.filter(|v| v.is_finite() && *v >= 0.0);
                        let dur = s.duration_secs.filter(|v| v.is_finite() && *v > 0.0);
                        let (playhead, _) = session_buffer_geometry(s);
                        let clock_text = match (pos, dur) {
                            (Some(p), Some(d)) => format!(
                                "{} / {} ({:.0}%)",
                                format_playback_clock(p),
                                format_playback_clock(d),
                                playhead
                            ),
                            (Some(p), None) => format_playback_clock(p),
                            (None, Some(d)) => format_playback_clock(d),
                            (None, None) => String::new(),
                        };
                        let started = if s.started_at_observed && !s.started_at.trim().is_empty() {
                            let formatted = fmt_time(context, s.started_at.trim());
                            if !formatted.is_empty() && formatted != "—" {
                                tt_with(context, "Started {time}", &[("time", &formatted)])
                            } else {
                                String::new()
                            }
                        } else {
                            String::new()
                        };
                        let time_parts: Vec<String> = [clock_text, started]
                            .into_iter()
                            .filter(|p| !p.is_empty())
                            .collect();

                        let buffered = effective_buffered_secs(s);
                        let buffer_label = buffered.map(|secs| {
                            let ahead = format_buffer_ahead(secs);
                            let label = tt_with(context, "Buffer {ahead}", &[("ahead", &ahead)]);
                            let tip = tt_with(
                                context,
                                "Playback progress: {progress}%, buffered ahead {buffer}",
                                &[("progress", &format!("{playhead:.0}")), ("buffer", &ahead)],
                            );
                            (label, tip)
                        });
                        let throttled = s.transcode_throttled == Some(true);
                        let is_paused = s.state.trim().eq_ignore_ascii_case("paused");
                        let speed_info = format_transcode_speed(s).and_then(|(title_key, display)| {
                            let rendered = match display {
                                TranscodeRateDisplay::Multiplier(spd) => {
                                    tt_with(context, "Encode {speed}", &[("speed", &spd)])
                                }
                                TranscodeRateDisplay::Fps(fps) => {
                                    if is_paused {
                                        return None;
                                    }
                                    tt_with(context, "Encode {fps}", &[("fps", &fps)])
                                }
                            };
                            Some((tt(context, title_key), rendered))
                        });
                        let bw_label = session_card_rate(s).map(|rate| {
                            if is_paused {
                                (
                                    "af-rate-paused font-medium",
                                    Some(tt(context, "Stream bitrate")),
                                    rate,
                                )
                            } else {
                                ("text-[var(--af-fg-secondary)] font-medium", None, rate)
                            }
                        });
                        view! {
                            <div class="af-session-meta-row text-xs tabular-nums">
                                <div class="af-session-meta-time af-fact-dd text-slate-400">
                                    {(!time_parts.is_empty()).then(|| view! {
                                        <div class="af-fact-line">
                                            {time_parts
                                                .into_iter()
                                                .map(|part| {
                                                    let tip = part.clone();
                                                    view! {
                                                        <span class="af-fact-token" title=tip>
                                                            <span class="af-fact-token-text">{part}</span>
                                                        </span>
                                                    }
                                                })
                                                .collect_view()}
                                        </div>
                                    })}
                                </div>
                                <div class="af-session-meta-chips flex flex-wrap items-center gap-x-3 gap-y-1">
                                    {buffer_label.map(|(lbl, tip)| view! {
                                        <span class="af-buffer-label" title=tip>
                                            <span class="af-buffer-swatch" aria-hidden="true"></span>
                                            <span>{lbl}</span>
                                        </span>
                                    })}
                                    {throttled.then(|| view! {
                                        <span
                                            class="af-tag"
                                            title=tt(context, "Transcoder is comfortably ahead and idling")
                                        >
                                            {tt(context, "Throttled")}
                                        </span>
                                    })}
                                    {speed_info.map(|(tip, spd)| view! {
                                        <span class="text-slate-400 tabular-nums whitespace-nowrap" title=tip>{spd}</span>
                                    })}
                                    {bw_label.map(|(cls, tip, bw)| view! {
                                        <span class=cls title=tip>{bw}</span>
                                    })}
                                </div>
                            </div>
                        }
                    })
                }}
            </div>
            <div class="af-session-facts-slot min-w-0">
                {move || {
                    session.with(|s| {
                        let SessionCardMediaTokens {
                            has_video,
                            video_tokens,
                            audio_container,
                            audio_tokens,
                        } = session_card_media_tokens(s);

                        let sub_parts = [
                            s.subtitle_language.trim().to_string(),
                            s.subtitle_codec.trim().to_string(),
                        ]
                        .into_iter()
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                        let burn_in = has_subtitle_burn_in(s);

                        let is_transcode = is_transcode_method(&s.play_method);
                        let hw_display =
                            hw_accel_display(&s.play_method, &s.hw_accel, s.is_video_direct);
                        let reasons_full = s
                            .transcode_reasons
                            .iter()
                            .map(|r| fmt_label(r.trim()))
                            .filter(|r| !r.is_empty())
                            .collect::<Vec<_>>();
                        let reasons_summary = if reasons_full.len() > 2 {
                            format!(
                                "{} (+{})",
                                reasons_full[..2].join(", "),
                                reasons_full.len() - 2
                            )
                        } else {
                            reasons_full.join(", ")
                        };
                        let reasons_tooltip = reasons_full.join(", ");
                        let show_transcode_row = is_transcode || !reasons_full.is_empty();
                        let transcode_row_label = if is_transcode {
                            tt(context, "Transcode")
                        } else {
                            tt(context, "Conversion")
                        };

                        let transfer_bytes = s
                            .session_data_bytes
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .map(crate::tabs::settings::bytes)
                            .unwrap_or_default();

                        let has_any = (has_video && !video_tokens.is_empty())
                            || audio_container.is_some()
                            || !audio_tokens.is_empty()
                            || !sub_parts.is_empty()
                            || burn_in
                            || show_transcode_row
                            || !transfer_bytes.is_empty();

                        has_any.then(|| {
                            let burn_cls = if sub_parts.is_empty() {
                                "af-burn-in"
                            } else {
                                "af-burn-in ml-1.5"
                            };
                            let transcode_title =
                                (!reasons_tooltip.is_empty()).then_some(reasons_tooltip);
                            let mut engine_tokens: Vec<(&'static str, String)> = Vec::new();
                            match hw_display {
                                HwDisplay::Hardware(engine) => {
                                    engine_tokens.push((
                                        "af-fact-token font-medium text-[var(--af-fg-primary)]",
                                        "HW".to_string(),
                                    ));
                                    if !engine.eq_ignore_ascii_case("HW") {
                                        engine_tokens.push((
                                            "af-fact-token font-medium text-[var(--af-fg-primary)]",
                                            engine,
                                        ));
                                    }
                                }
                                HwDisplay::Software => {
                                    engine_tokens.push((
                                        "af-fact-token font-medium text-[var(--af-fg-secondary)]",
                                        tt(context, "Software"),
                                    ));
                                }
                                HwDisplay::AudioOnly => {
                                    engine_tokens.push((
                                        "af-fact-token font-medium text-[var(--af-fg-secondary)]",
                                        tt(context, "Audio transcode"),
                                    ));
                                }
                                HwDisplay::None => {}
                            }
                            view! {
                                <dl class="af-session-facts text-xs pt-2 border-t border-[var(--af-rule-soft)]">
                                    {has_video.then(|| view! {
                                        <div class="min-w-0 af-session-fact-video">
                                            <dt class="af-caps">{tt(context, "Video")}</dt>
                                            <dd class="af-fact-dd text-[var(--af-fg-secondary)] tabular-nums mt-0.5">
                                                {if video_tokens.is_empty() {
                                                    view! { <span class="text-slate-500">{"—"}</span> }.into_any()
                                                } else {
                                                    view! {
                                                        <div class="af-fact-line">
                                                            {video_tokens
                                                                .into_iter()
                                                                .map(|(tok, nowrap)| {
                                                                    if nowrap {
                                                                        let tip = tok.clone();
                                                                        view! {
                                                                            <span class="af-fact-token" title=tip>
                                                                                <span class="af-fact-token-text">{tok}</span>
                                                                            </span>
                                                                        }
                                                                        .into_any()
                                                                    } else {
                                                                        view! {
                                                                            <span class="af-fact-token af-fact-token-wrap">{tok}</span>
                                                                        }
                                                                        .into_any()
                                                                    }
                                                                })
                                                                .collect_view()}
                                                        </div>
                                                    }
                                                    .into_any()
                                                }}
                                            </dd>
                                        </div>
                                    })}
                                    <div class="min-w-0 af-session-fact-audio">
                                        <dt class="af-caps">{tt(context, "Audio")}</dt>
                                        <dd class="af-fact-dd text-[var(--af-fg-secondary)] mt-0.5">
                                            {if audio_container.is_none() && audio_tokens.is_empty() {
                                                view! { <span class="text-slate-500">{"—"}</span> }.into_any()
                                            } else {
                                                let container_label = audio_container
                                                    .as_ref()
                                                    .map(|_| detail_label(context, "containerPipeline"));
                                                view! {
                                                    <div class="af-fact-line">
                                                        {audio_container.zip(container_label).map(|(tok, label)| {
                                                            let tip = format!("{label} {tok}");
                                                            view! {
                                                                <span class="af-fact-token" title=tip>
                                                                    <span class="af-fact-token-label">{label}</span>
                                                                    {" "}
                                                                    <span class="af-fact-token-text">{tok}</span>
                                                                </span>
                                                            }
                                                        })}
                                                        {audio_tokens
                                                            .into_iter()
                                                            .map(|(tok, nowrap)| {
                                                                if nowrap {
                                                                    let tip = tok.clone();
                                                                    view! {
                                                                        <span class="af-fact-token" title=tip>
                                                                            <span class="af-fact-token-text">{tok}</span>
                                                                        </span>
                                                                    }
                                                                    .into_any()
                                                                } else {
                                                                    view! {
                                                                        <span class="af-fact-token af-fact-token-wrap">{tok}</span>
                                                                    }
                                                                    .into_any()
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                }
                                                .into_any()
                                            }}
                                        </dd>
                                    </div>
                                    <div class="min-w-0">
                                        <dt class="af-caps">{tt(context, "Subtitles")}</dt>
                                        <dd class="text-[var(--af-fg-secondary)] break-words mt-0.5">
                                            {if sub_parts.is_empty() && !burn_in {
                                                view! { <span class="text-slate-500">{tt(context, "None")}</span> }.into_any()
                                            } else {
                                                view! {
                                                    {(!sub_parts.is_empty()).then(|| view! { <span>{sub_parts}</span> })}
                                                    {burn_in.then(|| view! {
                                                        <span class=burn_cls>{tt(context, "burn-in")}</span>
                                                    })}
                                                }
                                                .into_any()
                                            }}
                                        </dd>
                                    </div>
                                    <div class="min-w-0">
                                        <dt class="af-caps">{tt(context, "Transfer")}</dt>
                                        <dd class="text-[var(--af-fg-secondary)] tabular-nums mt-0.5">
                                            {if transfer_bytes.is_empty() {
                                                view! { <span class="text-slate-500">{"—"}</span> }.into_any()
                                            } else {
                                                view! { <span>{transfer_bytes}</span> }.into_any()
                                            }}
                                        </dd>
                                    </div>
                                    {show_transcode_row.then(|| view! {
                                        <div class="min-w-0 af-session-facts-wide">
                                            <dt class="af-caps">{transcode_row_label}</dt>
                                            <dd class="af-fact-dd text-[var(--af-fg-secondary)] mt-0.5" title=transcode_title>
                                                <div class="af-fact-line">
                                                    {engine_tokens
                                                        .into_iter()
                                                        .map(|(cls, tok)| {
                                                            let tip = tok.clone();
                                                            view! {
                                                                <span class=cls title=tip>
                                                                    <span class="af-fact-token-text">{tok}</span>
                                                                </span>
                                                            }
                                                        })
                                                        .collect_view()}
                                                    {(!reasons_summary.is_empty()).then(|| view! {
                                                        <span class="af-fact-token af-fact-token-wrap text-slate-400">
                                                            {reasons_summary}
                                                        </span>
                                                    })}
                                                </div>
                                            </dd>
                                        </div>
                                    })}
                                </dl>
                            }
                        })
                    })
                }}
            </div>
            <div class="af-session-footer pt-1">
                <button
                    type="button"
                    class="af-btn af-details-link"
                    on:click=move |_| {
                        let current = session.get_untracked();
                        let raw = raw_dashboard
                            .with_untracked(|data| {
                                find_raw_live_session(data, &current.provider, &current.session_id)
                            })
                            .unwrap_or_else(|| serde_json::to_value(current).unwrap_or_default());
                        on_inspect.run(raw);
                    }
                >
                    <span>{move || tt(context, "Playback details")}</span>
                    <span aria-hidden="true">{"›"}</span>
                </button>
            </div>
            </div>
        </article>
    }
}

/// Grouped playback fields for the details drawer (FN9). Source and target codecs
/// and containers stay paired on one row via `*Pipeline` keys; empty sections are omitted.
const DETAIL_GROUPS: [(&str, &[&str]); 6] = [
    (
        "Session",
        &[
            "provider",
            "serverName",
            "serverId",
            "userName",
            "itemType",
            "seriesName",
            "seasonNumber",
            "episodeNumber",
            "clientName",
            "appVersion",
            "deviceName",
            "deviceId",
            "isLan",
            "ipAddress",
            "state",
            "playMethod",
            "positionSecs",
            "watchedSecs",
            "durationSecs",
            "startedAt",
            "lastSeenAt",
            "provenance",
            "timestampCertainty",
            "byteAccuracy",
            "policyStatus",
        ],
    ),
    (
        "Video",
        &[
            "videoResolution",
            "videoRange",
            "videoCodecPipeline",
            "videoFramerate",
            "containerPipeline",
        ],
    ),
    (
        "Audio",
        &["audioCodecPipeline", "audioLayout", "audioLanguage"],
    ),
    (
        "Subtitles",
        &["subtitleCodec", "subtitleLanguage", "subtitleDelivery"],
    ),
    (
        "Transcode",
        &[
            "hwAccel",
            "transcodeProgressPct",
            "transcodeSpeed",
            "transcodeFps",
            "transcodeThrottled",
        ],
    ),
    (
        "Transfer",
        &[
            "bitrateBps",
            "bandwidthMbps",
            "bufferedSecs",
            "sessionDataBytes",
        ],
    ),
];

/// Returns the ordered keys rendered for a drawer group (FR5-N1 / OC5-1 / FC5-F2 / OC6-6).
/// Audio-only sessions omit the Video group and prepend `containerPipeline` to `DETAIL_GROUPS`'s
/// Audio key list without hard-coding a second copy.
pub(super) fn drawer_group_keys(
    group_title: &str,
    default_keys: &'static [&'static str],
    has_video: bool,
) -> Vec<&'static str> {
    if !has_video {
        if group_title == "Video" {
            return Vec::new();
        }
        if group_title == "Audio" {
            let mut keys = Vec::with_capacity(default_keys.len() + 1);
            if !default_keys.contains(&"containerPipeline") {
                keys.push("containerPipeline");
            }
            keys.extend_from_slice(default_keys);
            return keys;
        }
    }
    default_keys.to_vec()
}

fn detail_tooltip_raw(row: &Value, key: &str) -> String {
    if matches!(
        key,
        "videoCodecPipeline"
            | "audioCodecPipeline"
            | "containerPipeline"
            | "audioLayout"
            | "subtitleDelivery"
    ) {
        return String::new();
    }
    format_tooltip_raw_value(&row[key])
}

fn json_flag(stored: &Value) -> Option<bool> {
    match stored {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => {
            if n.as_i64() == Some(1) || n.as_u64() == Some(1) || n.as_f64() == Some(1.0) {
                Some(true)
            } else if n.as_i64() == Some(0) || n.as_u64() == Some(0) || n.as_f64() == Some(0.0) {
                Some(false)
            } else {
                None
            }
        }
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The label for a playback field. Fields that the page already names
/// elsewhere reuse that wording, and a value shown with its own unit gets a
/// label without one; every other field uses the catalog entry for its name.
fn detail_label(context: crate::state::AppContext, key: &str) -> String {
    let key = match key {
        "videoCodecPipeline" => "videoCodec",
        "audioCodecPipeline" => "audioCodec",
        "containerPipeline" => "container",
        other => other,
    };
    let named = match key {
        "provider" => "Provider",
        "serverId" => "Server ID",
        "userName" => "Viewer",
        "itemType" => "Media type",
        "seriesName" => "Series",
        "clientName" => "Client",
        "appVersion" => "App version",
        "deviceName" => "Device",
        "deviceId" => "Device ID",
        "isLan" => "Network",
        "ipAddress" => "IP address",
        "state" => "State",
        "playMethod" => "Play method",
        "videoRange" => "Video range",
        "videoFramerate" => "Framerate",
        "audioLayout" => "Audio layout",
        "subtitleLanguage" => "Subtitle language",
        "subtitleDelivery" => "Subtitle delivery",
        "bufferedSecs" => "Buffer ahead",
        "transcodeProgressPct" => "Transcode progress",
        "transcodeSpeed" => "Transcode speed",
        "transcodeFps" => "Transcode FPS",
        "transcodeThrottled" => "Transcoder throttled",
        "sessionDataBytes" => "Session data",
        "positionSecs" => "Position",
        "watchedSecs" => "Watch time",
        "durationSecs" => "Duration",
        "bitrateBps" => "Stream bitrate",
        "bandwidthMbps" => "Current throughput",
        "hwAccel" => "Transcode engine",
        _ => "",
    };
    if !named.is_empty() {
        return tt(context, named);
    }
    let translated = tt(context, key);
    if translated == key {
        fmt_label(key)
    } else {
        translated
    }
}

fn detail_label_for_row(context: crate::state::AppContext, row: &Value, key: &str) -> String {
    if key == "startedAt"
        && !text(row, "sessionId").trim().is_empty()
        && json_flag(&row["startedAtObserved"]) != Some(true)
    {
        return tt(context, "First seen");
    }
    detail_label(context, key)
}

/// A playback field's value for people: rates, durations, times and provider
/// enums are formatted. Empty when nothing was recorded.
fn detail_value(context: crate::state::AppContext, row: &Value, key: &str) -> String {
    if matches!(key, "ipAddress" | "deviceId") && !context.is_admin() {
        return String::new();
    }
    if key == "videoCodecPipeline" {
        return format_codec_pipeline(
            &text(row, "videoCodec"),
            &text(row, "targetVideoCodec"),
            json_flag(&row["isVideoDirect"]),
        );
    }
    if key == "audioCodecPipeline" {
        return format_codec_pipeline(
            &text(row, "audioCodec"),
            &text(row, "targetAudioCodec"),
            json_flag(&row["isAudioDirect"]),
        );
    }
    if key == "containerPipeline" {
        return format_container_pipeline(&text(row, "container"), &text(row, "targetContainer"));
    }
    if key == "audioLayout" {
        return format_audio_layout(&text(row, "audioLayout"), &text(row, "audioChannels"));
    }
    if key == "subtitleDelivery" {
        if has_subtitle_burn_in_row(row) {
            return tt(context, "Burn-in");
        }
        if !text(row, "subtitleCodec").trim().is_empty()
            || !text(row, "subtitleLanguage").trim().is_empty()
        {
            return tt(context, "Direct");
        }
        return String::new();
    }
    // Contracts 8, 12, 13 (OR2/NR1/FC3/FC3-M2/OC3-F3/NC3-4):
    // - audio-only transcodes -> "Audio only"
    // - live sessions map empty/"unknown"/software sentinels -> "Software"
    // - history rows (no sessionId) omit empty, map "unknown" -> "Unknown", sentinels -> "Software"
    // - literal "HW" renders as plain "HW" (never "HW · HW")
    if key == "hwAccel" {
        let play_method = text(row, "playMethod");
        if !is_transcode_method(&play_method) {
            return String::new();
        }
        let is_live = !text(row, "sessionId").trim().is_empty();
        let hw = text(row, "hwAccel");
        let hw = hw.trim();
        if json_flag(&row["isVideoDirect"]) == Some(true) || is_audio_only_hw_accel(hw) {
            return tt(context, "Audio only");
        }
        if hw.is_empty() {
            return if is_live {
                tt(context, "Software")
            } else {
                String::new()
            };
        }
        if hw.eq_ignore_ascii_case("unknown") {
            return if is_live {
                tt(context, "Software")
            } else {
                tt(context, "Unknown")
            };
        }
        return if is_hardware_accel(hw) {
            let upper = hw.to_ascii_uppercase();
            if upper == "HW" {
                "HW".to_string()
            } else {
                format!("HW · {upper}")
            }
        } else {
            tt(context, "Software")
        };
    }
    // NR3: reuse effective_buffered_secs (transcodeProgressPct fallback + remaining-duration clamp).
    if key == "bufferedSecs" {
        let decoded_session = contracts::decode::<PlaybackSession>(row);
        return effective_buffered_secs(&decoded_session)
            .map(format_buffer_ahead)
            .unwrap_or_default();
    }
    // OR6: ignore transcodeFps on Plex (older peers reported speed there), and hide when speed exists.
    if key == "transcodeFps" {
        if text(row, "provider").trim().eq_ignore_ascii_case("plex") {
            return String::new();
        }
        let speed_val = &row["transcodeSpeed"];
        let has_speed = speed_val
            .as_f64()
            .or_else(|| speed_val.as_str()?.trim().parse::<f64>().ok())
            .is_some_and(|v| v.is_finite() && (v * 10.0).round() > 0.0);
        if has_speed {
            return String::new();
        }
    }

    let stored = &row[key];
    if key == "isLan" {
        return match json_flag(stored) {
            Some(true) => tt(context, "LAN"),
            Some(false) => tt(context, "WAN"),
            None => String::new(),
        };
    }
    if key == "transcodeThrottled" {
        return match json_flag(stored) {
            Some(true) => tt(context, "Grid.yes"),
            Some(false) => tt(context, "Grid.no"),
            None => String::new(),
        };
    }
    if let Value::Bool(flag) = stored {
        return if *flag {
            tt(context, "Grid.yes")
        } else {
            tt(context, "Grid.no")
        };
    }
    let value = text(row, key);
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    let amount = stored
        .as_f64()
        .or_else(|| value.parse::<f64>().ok())
        .filter(|amount| amount.is_finite() && *amount >= 0.0);
    match (key, amount) {
        ("bitrateBps", Some(bits)) if bits > 0.0 => bitrate(bits),
        ("bitrateBps", _) => String::new(),
        ("bandwidthMbps", Some(megabits)) => format!("{megabits:.1} Mbps"),
        ("bandwidthMbps", _) => String::new(),
        ("sessionDataBytes", Some(bytes)) if bytes > 0.0 => crate::tabs::settings::bytes(bytes),
        ("sessionDataBytes", _) => String::new(),
        ("transcodeProgressPct", Some(pct)) if pct > 0.0 => format!("{pct:.1}%"),
        ("transcodeProgressPct", _) => String::new(),
        ("transcodeSpeed", Some(spd)) if (spd * 10.0).round() > 0.0 => format!("{spd:.1}×"),
        ("transcodeSpeed", _) => String::new(),
        ("transcodeFps", Some(fps)) => format_transcode_fps(fps).unwrap_or_default(),
        ("transcodeFps", _) => String::new(),
        ("videoFramerate", Some(fps)) if fps > 0.0 => format!("{fps:.2} fps"),
        ("videoFramerate", _) => String::new(),
        ("positionSecs", Some(seconds)) => format_playback_clock(seconds),
        ("positionSecs", _) => String::new(),
        ("durationSecs", Some(seconds)) if seconds > 0.0 => format_playback_clock(seconds),
        ("durationSecs", _) => String::new(),
        ("watchedSecs", Some(seconds)) => {
            duration(&crate::tabs::l10n::locale(context), Some(seconds))
        }
        ("watchedSecs", _) => String::new(),
        ("startedAt" | "lastSeenAt", _) => fmt_time(context, value),
        ("state", _) => session_state_label(context, value).1,
        ("playMethod", _) => play_method_label(context, value),
        ("videoResolution", _) => resolution_label(value),
        ("videoCodec" | "targetVideoCodec" | "audioCodec" | "targetAudioCodec", _) => {
            codec_label(value)
        }
        ("container" | "targetContainer", _) => value.to_ascii_uppercase(),
        ("deviceId" | "serverId" | "ipAddress", _) => value.to_string(),
        (
            "provider" | "itemType" | "provenance" | "timestampCertainty" | "byteAccuracy"
            | "policyStatus",
            _,
        ) => value_label(context, value),
        _ => tt(context, value),
    }
}

/// Transcode reasons as a sentence fragment, whether the provider sent a list
/// or one comma-separated string. Empty when the stream is not transcoding.
fn transcode_reasons(stored: &Value) -> String {
    let parts: Vec<String> = match stored {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                Value::Null | Value::Array(_) | Value::Object(_) => None,
            })
            .collect(),
        Value::String(joined) => joined.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    parts
        .iter()
        .map(|part| fmt_label(part.trim()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
pub(super) fn StreamingDetails(
    open: RwSignal<bool>,
    session: RwSignal<Value>,
    raw_dashboard: RwSignal<Value>,
    decoded: Memo<Dashboard>,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let busy = RwSignal::new(false);
    let command_ticket = RwSignal::new(0u64);
    let stop_confirm = RwSignal::new(false);
    let message = RwSignal::new(String::new());
    let last_seen_raw = RwSignal::new(None::<(String, String, Value)>);
    let last_seen_live = RwSignal::new(None::<(String, String, PlaybackSession)>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        open.set(false);
        stop_confirm.set(false);
        busy.set(false);
        message.set(String::new());
        last_seen_raw.set(None);
        last_seen_live.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            stop_confirm.set(false);
        }
    });
    // NC3-5: keep the last-seen live row while the drawer is open so an ended
    // session never reverts to the click-time snapshot.
    Effect::new(move |_| {
        if !open.get() {
            last_seen_raw.set(None);
            last_seen_live.set(None);
            return;
        }
        let snapshot = session.get();
        let provider = text(&snapshot, "provider");
        let sid = text(&snapshot, "sessionId");
        if sid.trim().is_empty() {
            last_seen_raw.set(None);
            last_seen_live.set(None);
            return;
        }
        if let Some(raw) = raw_dashboard.with(|data| find_raw_live_session(data, &provider, &sid)) {
            last_seen_raw.set(Some((provider.clone(), sid.clone(), raw)));
        }
        if let Some(live) = decoded.with(|d| {
            d.active_sessions
                .iter()
                .find(|s| s.session_id == sid && s.provider == provider)
                .cloned()
        }) {
            last_seen_live.set(Some((provider, sid, live)));
        }
    });
    // NR4/FC2/OR15/NC3-5: refresh displayed fields, controls, and ended state from live data.
    let drawer_state = Memo::new(move |_| {
        let snapshot = session.get();
        let cached_raw = last_seen_raw.get();
        let cached_live = last_seen_live.get();
        raw_dashboard.with(|raw_data| {
            decoded.with(|d| {
                resolve_drawer_state(
                    &snapshot,
                    raw_data,
                    &d.active_sessions,
                    cached_raw.as_ref(),
                    cached_live.as_ref(),
                )
            })
        })
    });
    let active_row = Memo::new(move |_| drawer_state.with(|state| state.raw_row.clone()));
    let live_session = Memo::new(move |_| drawer_state.with(|state| state.session.clone()));
    let formatted_metadata = formatted_metadata_memo(context, active_row);
    let is_ended = move || drawer_state.with(|state| state.is_ended);
    let drawer_wrap = NodeRef::<leptos::html::Div>::new();
    let focus_drawer_close = move || {
        // Use Promise microtasks (not setTimeout/rAF) so focus returns immediately after
        // ConfirmDialog's Modal Effect closes the top-layer dialog, even under fake clocks.
        spawn_local(async move {
            for _ in 0..2 {
                let _ = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(
                    &wasm_bindgen::JsValue::UNDEFINED,
                ))
                .await;
            }
            if open.try_get_untracked() != Some(true)
                || stop_confirm.try_get_untracked() != Some(false)
            {
                return;
            }
            if let Some(button) = drawer_wrap
                .get_untracked()
                .and_then(|wrap| wrap.query_selector(".af-modal-head button").ok().flatten())
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = button.focus();
            }
        });
    };
    Effect::new(move |_| {
        if sync_stop_confirm_open(open.get(), is_ended(), stop_confirm) {
            focus_drawer_close();
        }
    });
    let controllable = move || {
        context.is_admin()
            && context.can_write_area(crate::state::PeerArea::Services)
            && live_session.with(PlaybackSession::controllable)
    };
    let command = Callback::new(move |command: String| {
        let state = drawer_state.get_untracked();
        let was_confirm_open = stop_confirm.get_untracked();
        if block_command_if_ended(state.is_ended, stop_confirm) {
            if was_confirm_open && open.get_untracked() {
                focus_drawer_close();
            }
            return;
        }
        let current = state.session;
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
            || !current.controllable()
        {
            return;
        }
        if command == "message"
            && (!current.can_send_message || message.get_untracked().trim().is_empty())
        {
            return;
        }
        let id = current.session_id.clone();
        let body = json!({"command":command,"provider":current.provider,"header":"AetherFlow Notice","message":message.get_untracked()});
        command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = command_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Services,
            true,
            true,
            command_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, command_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/streaming/sessions/{}/command",
                        js_sys::encode_uri_component(&id)
                            .as_string()
                            .unwrap_or_default()
                    ),
                    Some(&body),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    context.toast(tt(context, "Playback command accepted."), false);
                    on_changed.run(());
                    if command == "message" {
                        message.set(String::new());
                    } else {
                        open.set(false);
                    }
                }
                Err(e) => context.toast(tt(context, &e.message), true),
            }
            stop_confirm.set(false);
        });
    });
    let is_paused = move || live_session.with(|s| s.state.trim().eq_ignore_ascii_case("paused"));
    let is_playing = move || live_session.with(|s| s.state.trim().eq_ignore_ascii_case("playing"));
    view! {
        <div class="af-streaming-drawer" node_ref=drawer_wrap>
            <Drawer open title="Playback session details">
                <div class="af-drawer-shell">
                    <div class="af-drawer-body space-y-4 min-w-0">
                        <div class="space-y-0.5 min-w-0">
                            <div class="flex items-start justify-between gap-2">
                                <h3 class="af-item-title break-words min-w-0">
                                    {move || recorded(&crate::tabs::l10n::locale(context), &active_row.get(), "itemName")}
                                </h3>
                                <Show when=is_ended>
                                    <span
                                        class="af-session-state shrink-0"
                                        data-state="ended"
                                        role="status"
                                    >
                                        {move || tt(context, "Ended")}
                                    </span>
                                </Show>
                            </div>
                            {move || {
                                let sub_parts = active_row.with(session_episode_subtitle_parts);
                                (!sub_parts.is_empty()).then(|| view! {
                                    <div class="af-fact-dd text-sm text-slate-300">
                                        <div class="af-fact-line">
                                            {sub_parts
                                                .into_iter()
                                                .map(|part| view! {
                                                    <span class="af-fact-token af-fact-token-wrap">
                                                        {part}
                                                    </span>
                                                })
                                                .collect_view()}
                                        </div>
                                    </div>
                                })
                            }}
                        </div>
                        {move || {
                            let row = active_row.get();
                            let id = text(&row, "serverId");
                            let provider = text(&row, "provider");
                            if id.is_empty() {
                                return view! {
                                    <p class="text-sm text-slate-400">
                                        {tt(context, "Server identity is unrecorded for this playback record.")}
                                    </p>
                                }
                                .into_any();
                            }
                            match servers
                                .get()
                                .into_iter()
                                .find(|s| s.provider == provider && s.server_id == id)
                            {
                                Some(server) => {
                                    let identity_part = tt_with(
                                        context,
                                        "Server identity matches {name} ({id})",
                                        &[("name", &server.name), ("id", &id)],
                                    );
                                    let status_part = tt(context, server.status_key());
                                    let status_tip = status_part.clone();
                                    view! {
                                        <div class="af-fact-dd text-xs text-slate-400">
                                            <div class="af-fact-line">
                                                <span class="af-fact-token af-fact-token-wrap">
                                                    {identity_part}
                                                </span>
                                                <span class="af-fact-token" title=status_tip>
                                                    <span class="af-fact-token-text">{status_part}</span>
                                                </span>
                                            </div>
                                        </div>
                                    }
                                    .into_any()
                                }
                                None => view! {
                                    <p class="text-sm text-slate-400">
                                        {tt_with(context, "Server identity {id} does not match a currently verified server. Check its binding before importing history.", &[("id", &id)])}
                                    </p>
                                }
                                .into_any(),
                            }
                        }}
                        <div class="space-y-4 min-w-0">
                            {move || {
                                let row = active_row.get();
                                let ended = is_ended();
                                let has_video = row_has_video(&row);
                                let reasons = transcode_reasons(&row["transcodeReasons"]);
                                DETAIL_GROUPS
                                    .iter()
                                    .filter_map(|&(group_title, default_keys)| {
                                        let keys =
                                            drawer_group_keys(group_title, default_keys, has_video);
                                        let entries: Vec<(String, String, Option<String>)> = keys
                                            .iter()
                                            .filter_map(|&key| {
                                                let value = if key == "state" && ended {
                                                    tt(context, "Ended")
                                                } else {
                                                    detail_value(context, &row, key)
                                                };
                                                (!value.is_empty()).then(|| {
                                                    let stored = detail_tooltip_raw(&row, key);
                                                    let precise = (!stored.is_empty()
                                                        && stored != value)
                                                        .then_some(stored);
                                                    (
                                                        detail_label_for_row(context, &row, key),
                                                        value,
                                                        precise,
                                                    )
                                                })
                                            })
                                            .collect();
                                        let show_reasons =
                                            group_title == "Transcode" && !reasons.is_empty();
                                        (!entries.is_empty() || show_reasons).then(|| {
                                            let count = entries.len();
                                            let reasons_line = reasons.clone();
                                            view! {
                                                <section class="af-drawer-group min-w-0">
                                                    <h4 class="af-caps af-drawer-group-title">
                                                        {tt(context, group_title)}
                                                    </h4>
                                                    <dl class="af-drawer-dl text-sm">
                                                        {entries
                                                            .into_iter()
                                                            .enumerate()
                                                            .map(|(idx, (label, value, precise))| {
                                                                let cell_cls = if count % 2 == 1
                                                                    && idx + 1 == count
                                                                {
                                                                    "min-w-0 af-drawer-dl-odd-last"
                                                                } else {
                                                                    "min-w-0"
                                                                };
                                                                view! {
                                                                    <div class=cell_cls>
                                                                        <dt class="text-xs text-slate-400">{label}</dt>
                                                                        <dd class="break-words tabular-nums" title=precise>{value}</dd>
                                                                    </div>
                                                                }
                                                            })
                                                            .collect_view()}
                                                        {show_reasons.then(|| view! {
                                                            <div class="min-w-0 af-drawer-dl-full">
                                                                <dt class="text-xs text-slate-400">
                                                                    {tt(context, "Transcode reasons")}
                                                                </dt>
                                                                <dd class="break-words">{reasons_line}</dd>
                                                            </div>
                                                        })}
                                                    </dl>
                                                </section>
                                            }
                                        })
                                    })
                                    .collect_view()
                            }}
                        </div>
                        <details>
                            <summary class="af-disclosure">
                                {move || tt(context, "Full playback metadata")}
                            </summary>
                            <pre class="af-code p-3 mt-2 text-xs whitespace-pre-wrap break-all max-h-80 overflow-auto">
                                {move || formatted_metadata.get()}
                            </pre>
                        </details>
                    </div>
                    <Show when=controllable>
                        <footer class="af-drawer-footer">
                            <div class="af-actions af-drawer-actions">
                                <button
                                    type="button"
                                    class="af-btn"
                                    disabled=move || busy.get() || is_ended() || is_paused()
                                    on:click=move |_| command.run("pause".into())
                                >
                                    {move || tt(context, "Pause")}
                                </button>
                                <button
                                    type="button"
                                    class="af-btn"
                                    disabled=move || busy.get() || is_ended() || is_playing()
                                    on:click=move |_| command.run("resume".into())
                                >
                                    {move || tt(context, "Resume")}
                                </button>
                                <button
                                    type="button"
                                    class="af-btn"
                                    data-tone="danger"
                                    disabled=move || busy.get() || is_ended()
                                    on:click=move |_| stop_confirm.set(true)
                                >
                                    {move || tt(context, "Stop")}
                                </button>
                            </div>
                            <Show when=move || live_session.with(|s| s.can_send_message)>
                                <div class="af-drawer-message-row">
                                    <label class="af-drawer-message-field text-xs text-slate-400">
                                        <span class="sr-only">
                                            {move || tt(context, "Message viewer")}
                                        </span>
                                        <input
                                            class="af-input w-full"
                                            placeholder=move || tt(context, "Message viewer")
                                            disabled=move || busy.get() || is_ended()
                                            prop:value=move || message.get()
                                            on:input=move |e| message.set(event_target_value(&e))
                                        />
                                    </label>
                                    <div class="af-actions af-drawer-actions shrink-0">
                                        <button
                                            type="button"
                                            class="af-btn"
                                            data-tone="accent"
                                            aria-label=move || tt(context, "Send on-screen message")
                                            disabled=move || {
                                                busy.get()
                                                    || is_ended()
                                                    || message.get().trim().is_empty()
                                            }
                                            on:click=move |_| command.run("message".into())
                                        >
                                            {move || tt(context, "Send")}
                                        </button>
                                    </div>
                                </div>
                            </Show>
                        </footer>
                    </Show>
                </div>
            </Drawer>
        </div>
        <ConfirmDialog
            open=stop_confirm
            title="Stop this playback session?"
            message="This immediately stops the selected viewer's playback. Verify the viewer and media title before confirming."
            busy=Signal::derive(move || busy.get())
            on_confirm=Callback::new(move |()| command.run("stop".into()))
        />
    }
}

pub(super) fn library_servers(servers: &[ProviderStatus]) -> Vec<ProviderStatus> {
    servers
        .iter()
        .filter(|server| {
            matches!(server.status.as_str(), "connected" | "demo")
                && server.library_counts.is_some()
        })
        .cloned()
        .collect()
}

#[component]
pub(super) fn LibraryOverview(servers: Signal<Vec<ProviderStatus>>) -> impl IntoView {
    let context = app();
    let connected_libraries = Memo::new(move |_| servers.with(|list| library_servers(list)));
    view! {
        <Show when=move || !connected_libraries.with(Vec::is_empty)>
            <Section title="Media library">
                <div class="space-y-6">
                    {move || {
                        let locale = crate::tabs::l10n::locale(context);
                        let list = connected_libraries.get();
                        list.into_iter()
                            .filter_map(|server| {
                                let counts = server.library_counts.clone()?;
                                let entries = counts.metric_entries();
                                let grid_cls = if entries.len() >= 5 {
                                    "af-hairline-grid grid-cols-2 xl:grid-cols-5"
                                } else {
                                    "af-hairline-grid grid-cols-2 lg:grid-cols-4"
                                };
                                let server_name = if server.name.trim().is_empty() {
                                    fmt_label(&server.provider)
                                } else {
                                    server.name.clone()
                                };
                                let provider_label = fmt_label(&server.provider);
                                let mut meta_parts: Vec<String> = Vec::new();
                                if !provider_label.is_empty()
                                    && !server_name.eq_ignore_ascii_case(&provider_label)
                                {
                                    meta_parts.push(provider_label);
                                }
                                let version = server.version.trim();
                                if !version.is_empty() {
                                    meta_parts.push(version.to_string());
                                }
                                let provider_attr = server.provider.trim().to_ascii_lowercase();
                                let locale_copy = locale.clone();
                                Some(view! {
                                    <div class="space-y-2">
                                        <div class="flex flex-wrap items-baseline justify-between gap-2">
                                            <h3 class="af-item-title min-w-0 break-words">
                                                {server_name}
                                            </h3>
                                            {(!meta_parts.is_empty()).then(|| view! {
                                                <div class="af-fact-dd text-xs text-slate-400">
                                                    <div class="af-fact-line">
                                                        {meta_parts
                                                            .into_iter()
                                                            .map(|part| {
                                                                let tip = part.clone();
                                                                view! {
                                                                    <span class="af-fact-token" title=tip>
                                                                        <span class="af-fact-token-text">{part}</span>
                                                                    </span>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                </div>
                                            })}
                                        </div>
                                        <div
                                            class=grid_cls
                                            data-testid="streaming-library-grid"
                                            data-provider=provider_attr
                                        >
                                            {entries
                                                .into_iter()
                                                .map(|(label, key, count)| {
                                                    let formatted = format_library_count(count, &locale_copy);
                                                    let test_id = format!("library-count-{key}");
                                                    view! {
                                                        <div class="af-tile">
                                                            <p class="af-caps">{tt(context, label)}</p>
                                                            <p
                                                                class="text-xl font-semibold tabular-nums mt-1"
                                                                data-testid=test_id
                                                            >
                                                                {formatted}
                                                            </p>
                                                        </div>
                                                    }
                                                })
                                                .collect_view()}
                                        </div>
                                    </div>
                                })
                            })
                            .collect_view()
                    }}
                </div>
            </Section>
        </Show>
    }
}

pub(super) fn partition_scheduled_tasks(
    tasks: &[ScheduledTask],
) -> (Vec<ScheduledTask>, Vec<ScheduledTask>) {
    let mut highlighted = Vec::new();
    let mut rest = Vec::new();
    for task in tasks {
        if task.is_highlighted() {
            highlighted.push(task.clone());
        } else {
            rest.push(task.clone());
        }
    }
    (highlighted, rest)
}

#[component]
fn ScheduledTaskRow(
    task: ScheduledTask,
    busy_task: RwSignal<Option<String>>,
    on_trigger: Callback<(String, String, &'static str)>,
) -> impl IntoView {
    let context = app();
    let task_id = task.id.clone();
    let provider = task.provider.clone();
    let row_key = format!("{}:{}", provider, task_id);
    let is_running = task.is_running();
    let is_cancelling = task.is_cancelling();
    let progress = task.progress_clamped();
    let progress_text = task.format_progress();
    let state_key = task.state_key();
    let state_tone = task.state_tone();
    let task_name = task.name.clone();
    let task_name_aria = task_name.clone();
    let task_key_attr = task.key.clone();
    let description = task.description.trim().to_string();
    let last_error = task.last_error_message.trim().to_string();
    let last_failed = task.last_execution_status.eq_ignore_ascii_case("failed");
    let mut meta_tokens: Vec<String> = Vec::new();
    if !task.category.trim().is_empty() {
        meta_tokens.push(task.category.trim().to_string());
    }
    if !task.server_name.trim().is_empty() {
        meta_tokens.push(task.server_name.trim().to_string());
    } else if !task.provider.trim().is_empty() {
        meta_tokens.push(fmt_label(&task.provider));
    }
    if !task.last_execution_status.trim().is_empty() {
        let status_label = fmt_label(&task.last_execution_status);
        let ended = if !task.last_execution_end.trim().is_empty() {
            fmt_time(context, &task.last_execution_end)
        } else {
            String::new()
        };
        if !ended.is_empty() && ended != "—" {
            meta_tokens.push(format!("{status_label} · {ended}"));
        } else {
            meta_tokens.push(status_label);
        }
    }
    let can_control = context.is_admin()
        && matches!(provider.as_str(), "jellyfin" | "emby")
        && !task_id.is_empty();
    let row_key_busy = row_key.clone();
    view! {
        <div
            class="af-row py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-3"
            data-testid="scheduled-task-row"
            data-task-key=task_key_attr
            data-task-state=state_key
        >
            <div class="min-w-0 flex-1 space-y-1.5">
                <div class="flex flex-wrap items-center gap-2">
                    <span class="af-item-title min-w-0 break-words">{task_name}</span>
                    <Badge
                        label=Signal::derive(move || tt(context, state_key))
                        tone=state_tone
                    />
                    {progress_text.map(|pct| view! {
                        <span
                            class="text-xs font-mono text-slate-300 tabular-nums"
                            data-testid="scheduled-task-progress"
                        >
                            {pct}
                        </span>
                    })}
                </div>
                {progress.filter(|_| is_running).map(|pct| view! {
                    <progress
                        class="w-full"
                        max="100"
                        value=format!("{pct:.1}")
                        aria-label=task_name_aria
                    ></progress>
                })}
                {(!description.is_empty()).then(|| view! {
                    <p class="text-xs text-slate-400 break-words">{description}</p>
                })}
                {(!meta_tokens.is_empty()).then(|| view! {
                    <div class="af-fact-dd text-xs text-slate-400">
                        <div class="af-fact-line">
                            {meta_tokens
                                .into_iter()
                                .map(|token| {
                                    let tip = token.clone();
                                    view! {
                                        <span class="af-fact-token" title=tip>
                                            <span class="af-fact-token-text">{token}</span>
                                        </span>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </div>
                })}
                {(last_failed && !last_error.is_empty()).then(|| view! {
                    <p role="status" class="text-xs text-rose-300 break-words">{last_error}</p>
                })}
            </div>
            {can_control.then(|| {
                let id_click = task_id.clone();
                let provider_click = provider.clone();
                let busy_key = row_key_busy.clone();
                let action: &'static str = if is_running { "stop" } else { "start" };
                let tone_attr = if is_running { "danger" } else { "accent" };
                let label_key = if is_cancelling {
                    "Cancelling"
                } else if is_running {
                    "Stop"
                } else {
                    "Run"
                };
                view! {
                    <div class="af-actions shrink-0">
                        <button
                            type="button"
                            class="af-btn"
                            data-tone=tone_attr
                            disabled=move || {
                                is_cancelling
                                    || busy_task.with(|b| b.as_deref() == Some(busy_key.as_str()))
                                    || !context.can_write_area(crate::state::PeerArea::Services)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Services, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                on_trigger.run((provider_click.clone(), id_click.clone(), action));
                            }
                        >
                            {move || tt(context, label_key)}
                        </button>
                    </div>
                }
            })}
        </div>
    }
}

#[component]
pub(super) fn ScheduledTasksSection(
    decoded: Memo<Dashboard>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let tasks = Memo::new(move |_| decoded.with(|d| d.scheduled_tasks.clone()));
    let busy_task = RwSignal::new(None::<String>);
    let generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        generation.update(|n| *n = n.wrapping_add(1));
        busy_task.set(None);
    });
    let trigger = Callback::new(
        move |(provider, task_id, action): (String, String, &'static str)| {
            if !context.is_admin_untracked()
                || !context.can_write_area_untracked(crate::state::PeerArea::Services)
                || busy_task.with_untracked(Option::is_some)
            {
                return;
            }
            let session_epoch = context.session_epoch.get_untracked();
            let server_epoch = context.server_epoch.get_untracked();
            let grant_epoch =
                context.area_revocation_epoch_untracked(crate::state::PeerArea::Services);
            generation.update(|n| *n = n.wrapping_add(1));
            let ticket = generation.get_untracked();
            let key = format!("{provider}:{task_id}");
            busy_task.set(Some(key));
            let encoded_id = percent_encode_header_component(&task_id);
            let path = format!("/api/v1/admin/streaming/tasks/{encoded_id}/command");
            let body = json!({
                "provider": provider,
                "action": action,
            });
            spawn_local(async move {
                let result = ApiClient.post(&path, Some(&body)).await;
                let is_current = generation.try_get_untracked() == Some(ticket)
                    && context.session_epoch.try_get_untracked() == Some(session_epoch)
                    && context.server_epoch.try_get_untracked() == Some(server_epoch)
                    && context.area_revocation_epoch_untracked(crate::state::PeerArea::Services)
                        == grant_epoch;
                if !is_current {
                    return;
                }
                busy_task.set(None);
                match result {
                    Ok(data) => {
                        let msg = data["message"].as_str().unwrap_or(if action == "stop" {
                            "Scheduled task stop requested."
                        } else {
                            "Scheduled task started."
                        });
                        context.toast(tt(context, msg), false);
                        on_changed.run(());
                    }
                    Err(error) => {
                        context.toast(tt(context, &error.message), true);
                    }
                }
            });
        },
    );

    view! {
        <Show when=move || !tasks.with(Vec::is_empty)>
            <Section title="Scheduled tasks">
                {move || {
                    let all_tasks = tasks.get();
                    let (highlighted, rest) = partition_scheduled_tasks(&all_tasks);
                    let rest_count = rest.len();
                    let running_count = all_tasks.iter().filter(|t| t.is_running()).count();
                    view! {
                        <div class="space-y-4">
                            {(running_count > 0).then(|| view! {
                                <p class="text-xs text-slate-400 tabular-nums" role="status">
                                    {tt_with(
                                        context,
                                        "Running tasks: {count}",
                                        &[("count", &running_count.to_string())],
                                    )}
                                </p>
                            })}
                            {(!highlighted.is_empty()).then(|| view! {
                                <div>
                                    {highlighted
                                        .into_iter()
                                        .map(|task| {
                                            view! {
                                                <ScheduledTaskRow
                                                    task
                                                    busy_task
                                                    on_trigger=trigger
                                                />
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            })}
                            {(rest_count > 0).then(|| view! {
                                <details>
                                    <summary class="af-disclosure">
                                        {tt_with(
                                            context,
                                            "More scheduled tasks ({count})",
                                            &[("count", &rest_count.to_string())],
                                        )}
                                    </summary>
                                    <div>
                                        {rest
                                            .into_iter()
                                            .map(|task| {
                                                view! {
                                                    <ScheduledTaskRow
                                                        task
                                                        busy_task
                                                        on_trigger=trigger
                                                    />
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                </details>
                            })}
                        </div>
                    }
                }}
            </Section>
        </Show>
    }
}

#[component]
pub(super) fn ProviderCards(
    servers: Signal<Vec<ProviderStatus>>,
    config: RwSignal<ProviderStatus>,
    config_open: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
            <div class="af-hairline-grid grid-cols-1 md:grid-cols-3 empty:hidden">
                {move || {
                    servers
                        .get()
                        .into_iter()
                        .map(|server| {
                            let selected = server.clone();
                            let server = StoredValue::new(server);
                            view! {
                                <section class="af-tile flex flex-col gap-2">
                                        <div class="flex items-start justify-between gap-3">
                                            <h3 class="af-item-title min-w-0 break-words">{move || server.with_value(|server| if server.name.trim().is_empty() { tt(context, "Unnamed server") } else { server.name.clone() })}</h3>
                                            <Badge
                                                label=Signal::derive(move || server.with_value(|server| tt(context, server.status_key())))
                                                tone=server.with_value(|server| server.status_tone())
                                            />
                                        </div>
                                        {move || {
                                            // Provider, version and identity: only the parts
                                            // the server reported.
                                            let facts = server
                                                .with_value(|server| {
                                                    [
                                                        fmt_label(&server.provider),
                                                        server.version.trim().to_string(),
                                                        server.server_id.trim().to_string(),
                                                    ]
                                                })
                                                .into_iter()
                                                .filter(|part| !part.is_empty())
                                                .collect::<Vec<_>>()
                                                .join(" · ");
                                            (!facts.is_empty())
                                                .then(|| view! { <p class="text-xs text-slate-400 break-all">{facts}</p> })
                                        }}
                                        {move || {
                                            let locale = crate::tabs::l10n::locale(context);
                                            let summary_tokens = server.with_value(|server| {
                                                if !matches!(server.status.as_str(), "connected" | "demo") {
                                                    return Vec::new();
                                                }
                                                server
                                                    .library_counts
                                                    .as_ref()
                                                    .filter(|counts| counts.total() > 0)
                                                    .map(|counts| {
                                                        counts
                                                            .metric_entries()
                                                            .into_iter()
                                                            .filter(|(_, _, count)| *count > 0)
                                                            .map(|(label, _, count)| {
                                                                format!(
                                                                    "{}: {}",
                                                                    tt(context, label),
                                                                    format_library_count(count, &locale)
                                                                )
                                                            })
                                                            .collect::<Vec<_>>()
                                                    })
                                                    .unwrap_or_default()
                                            });
                                            (!summary_tokens.is_empty()).then(|| {
                                                view! {
                                                    <div class="af-fact-dd text-xs text-slate-300 tabular-nums">
                                                        <div class="af-fact-line">
                                                            {summary_tokens
                                                                .into_iter()
                                                                .map(|token| {
                                                                    let tip = token.clone();
                                                                    view! {
                                                                        <span class="af-fact-token" title=tip>
                                                                            <span class="af-fact-token-text">{token}</span>
                                                                        </span>
                                                                    }
                                                                })
                                                                .collect_view()}
                                                        </div>
                                                    </div>
                                                }
                                            })
                                        }}
                                        {move || {
                                            // The explanation takes the colour of the status
                                            // above it instead of adding a second signal.
                                            let (message, tone) = server
                                                .with_value(|server| {
                                                    (
                                                        server.error_message.clone().unwrap_or_default(),
                                                        match server.status_tone() {
                                                            "danger" => "text-xs break-words text-rose-300",
                                                            "warning" => "text-xs break-words text-amber-300",
                                                            _ => "text-xs break-words text-slate-400",
                                                        },
                                                    )
                                                });
                                            (!message.trim().is_empty())
                                                .then(|| view! { <p role="status" class=tone>{tt(context, &message)}</p> })
                                        }}
                                        {context
                                            .is_admin()
                                            .then(|| {
                                                view! {
                                                    <div class="af-actions mt-auto">
                                                    <button
                                                        class="af-btn"
                                                        disabled=move || {
                                                            !context.can_write_area(
                                                                crate::state::PeerArea::Settings,
                                                            )
                                                        }
                                                        title=move || {
                                                            context
                                                                .area_block_reason(
                                                                    crate::state::PeerArea::Settings,
                                                                    true,
                                                                )
                                                                .unwrap_or_default()
                                                        }
                                                        on:click=move |_| {
                                                            if !context.is_admin_untracked()
                                                                || !context.can_write_area_untracked(
                                                                    crate::state::PeerArea::Settings,
                                                                )
                                                            {
                                                                return;
                                                            }
                                                            config.set(selected.clone());
                                                            config_open.set(true);
                                                        }
                                                    >
                                                        {move || tt(context, "Connection & identity")}
                                                    </button>
                                                    </div>
                                                }
                                            })}
                                </section>
                            }
                        })
                        .collect_view()
                }}
            </div>
    }
}
#[component]
pub(super) fn DemoTelemetryBanner(
    dashboard: crate::state::ApiResource,
    decoded: Memo<Dashboard>,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let is_demo_mode = Memo::new(move |_| decoded.with(|d| d.live_summary.is_demo_mode));
    let show_banner = Signal::derive(move || {
        !dashboard.data.with(Value::is_null)
            && servers
                .with(|list| demo_controls_visible(context.is_admin(), list, is_demo_mode.get()))
    });
    let confirm_open = RwSignal::new(false);
    let pending_action = RwSignal::new(String::new());
    let typed_confirmation = RwSignal::new(String::new());
    let stale_error = RwSignal::new(None::<&'static str>);
    let busy = RwSignal::new(false);
    let demo_ticket = RwSignal::new(0u64);

    let block_reason = Signal::derive(move || {
        let action = pending_action.get();
        if action.is_empty() {
            return None;
        }
        let loaded = !dashboard.data.with(Value::is_null);
        let has_error = dashboard.error.with(Option::is_some);
        let demo = is_demo_mode.get();
        servers.with(|list| {
            demo_submission_block_reason(context.is_admin(), loaded, has_error, list, demo, &action)
        })
    });

    let confirm_captured = crate::tabs::l10n::guard_modal_server_switch(confirm_open);

    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        confirm_open.set(false);
        pending_action.set(String::new());
        typed_confirmation.set(String::new());
        stale_error.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm_open.set(false);
            typed_confirmation.set(String::new());
            stale_error.set(None);
        }
    });
    Effect::new(move |_| {
        if !confirm_open.get() {
            typed_confirmation.set(String::new());
            stale_error.set(None);
        }
    });

    let open_confirm = move |action: &'static str| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
            || busy.get_untracked()
            || dashboard.data.with_untracked(Value::is_null)
            || dashboard.error.with_untracked(Option::is_some)
        {
            return;
        }
        let demo = is_demo_mode.get_untracked();
        if servers.with_untracked(|list| {
            demo_submission_block_reason(
                context.is_admin_untracked(),
                true,
                false,
                list,
                demo,
                action,
            )
            .is_some()
        }) {
            return;
        }
        stale_error.set(None);
        pending_action.set(action.into());
        typed_confirmation.set(String::new());
        confirm_open.set(true);
    };

    let submit_demo = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
        {
            return;
        }
        let server_epoch = context.server_epoch.get_untracked();
        let current_server = context.active_server_id.get_untracked();
        if let Some(captured) = confirm_captured.get_untracked() {
            if captured.server_epoch != server_epoch || captured.server_id != current_server {
                confirm_open.set(false);
                context.toast(tt(context, "PeerSwitch.staleConfirmBlocked"), true);
                return;
            }
        }
        let action = pending_action.get_untracked();
        let typed = typed_confirmation.get_untracked();
        if !demo_action_confirmed(&action, &typed) {
            return;
        }
        let loaded = !dashboard.data.with_untracked(Value::is_null);
        let has_error = dashboard.error.with_untracked(Option::is_some);
        let demo = is_demo_mode.get_untracked();
        let blocked = servers.with_untracked(|list| {
            demo_submission_block_reason(
                context.is_admin_untracked(),
                loaded,
                has_error,
                list,
                demo,
                &action,
            )
        });
        if let Some(reason) = blocked {
            stale_error.set(Some(reason));
            context.toast(tt(context, reason), true);
            return;
        }
        stale_error.set(None);
        demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = demo_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Services,
            true,
            true,
            demo_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, demo_ticket, ticket);
        spawn_local(async move {
            let body =
                serde_json::to_value(StreamingDemoRequest { action: &action }).unwrap_or_default();
            let result = ApiClient
                .post("/api/v1/admin/streaming/demo", Some(&body))
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    let _response = contracts::decode::<StreamingDemoResponse>(&value);
                    confirm_open.set(false);
                    typed_confirmation.set(String::new());
                    stale_error.set(None);
                    on_changed.run(());
                    let fallback = if action == "clear" {
                        "Demo telemetry cleared."
                    } else {
                        "Demo Jellyfin streams, codecs, and bandwidth telemetry loaded."
                    };
                    context.toast(tt(context, fallback), false);
                }
                Err(error) => {
                    context.toast(tt(context, &error.message), true);
                }
            }
        });
    });

    view! {
        <Show when=move || show_banner.get()>
            <section class="af-notice af-notice-info">
                <div class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
                    <div class="space-y-1 min-w-0">
                        <h3 class="af-item-title">
                            {move || {
                                if is_demo_mode.get() {
                                    tt(
                                        context,
                                        "Demo Telemetry Active — Connect Your Jellyfin Server Anytime",
                                    )
                                } else {
                                    tt(
                                        context,
                                        "Connect Jellyfin to Track Live Streams, Bandwidth & Play Statistics",
                                    )
                                }
                            }}
                        </h3>
                        <p class="text-xs text-slate-400">
                            {move || tt(
                                context,
                                "Demo telemetry writes synthetic Jellyfin session and history entries for previewing charts without a live server.",
                            )}
                        </p>
                    </div>
                    <div class="af-actions af-actions-end">
                        <Show
                            when=move || is_demo_mode.get()
                            fallback=move || {
                                view! {
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-tone="accent"
                                        disabled=move || {
                                            busy.get()
                                                || dashboard.error.with(Option::is_some)
                                                || !context.can_write_area(
                                                    crate::state::PeerArea::Services,
                                                )
                                        }
                                        title=move || {
                                            context
                                                .area_block_reason(
                                                    crate::state::PeerArea::Services,
                                                    true,
                                                )
                                                .unwrap_or_default()
                                        }
                                        on:click=move |_| open_confirm("seed")
                                    >
                                        {move || tt(context, "Load Demo Telemetry")}
                                    </button>
                                }
                            }
                        >
                            <button
                                type="button"
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || {
                                    busy.get()
                                        || dashboard.error.with(Option::is_some)
                                        || !context.can_write_area(crate::state::PeerArea::Services)
                                }
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Services, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| open_confirm("clear")
                            >
                                {move || tt(context, "Clear Demo Data")}
                            </button>
                        </Show>
                    </div>
                </div>
            </section>
        </Show>
        <Modal
            open=confirm_open
            title=Signal::derive(move || {
                let base = if pending_action.get() == "clear" {
                    "Clear streaming demo telemetry?"
                } else {
                    "Load streaming demo telemetry?"
                };
                let server = confirm_captured
                    .get()
                    .and_then(|c| c.server_name)
                    .or_else(|| context.active_server_name());
                crate::tabs::l10n::confirm_dialog_title(context, base, server.as_deref())
            })
        >
            <div class="space-y-4">
                <p class="text-sm text-slate-300">
                    {move || {
                        if pending_action.get() == "clear" {
                            tt(
                                context,
                                "This removes synthetic demo streaming history and disables demo mode.",
                            )
                        } else {
                            tt(
                                context,
                                "This seeds synthetic Jellyfin streams and demo history into the streaming database.",
                            )
                        }
                    }}
                </p>
                {move || {
                    block_reason
                        .get()
                        .or_else(|| stale_error.get())
                        .map(|reason| {
                            view! {
                                <p role="alert" class="af-notice af-notice-warn">
                                    {move || tt(context, reason)}
                                </p>
                            }
                        })
                }}
                <label class="block text-xs text-slate-400">
                    <span class="block mb-1.5">
                        {move || {
                            let act = pending_action.get();
                            tt_with(
                                context,
                                "Type {phrase} to confirm demo telemetry change",
                                &[("phrase", demo_confirmation_phrase(&act))],
                            )
                        }}
                    </span>
                    <input
                        type="text"
                        class="af-input w-full"
                        autocomplete="off"
                        spellcheck="false"
                        disabled=move || busy.get()
                        prop:value=move || typed_confirmation.get()
                        on:input=move |event| typed_confirmation.set(event_target_value(&event))
                    />
                </label>
                <div class="af-actions af-actions-end">
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || busy.get()
                        on:click=move |_| confirm_open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || {
                            busy.get()
                                || !context.is_admin()
                                || !context.can_write_area(crate::state::PeerArea::Services)
                                || block_reason.get().is_some()
                                || !demo_action_confirmed(
                                    &pending_action.get(),
                                    &typed_confirmation.get(),
                                )
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Services, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| submit_demo.run(())
                    >
                        {move || tt(context, "Common.confirm")}
                    </button>
                </div>
            </div>
        </Modal>
    }
}

#[component]
pub(super) fn ActiveSessions(
    dashboard: crate::state::ApiResource,
    decoded: Memo<Dashboard>,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let inspect = on_inspect;
    let summary_stats = Memo::new(move |_| {
        decoded.with(|record| {
            (!record.active_sessions.is_empty()).then(|| compute_live_summary_stats(record))
        })
    });
    let session_keys = Memo::new(move |_| {
        decoded.with(|record| {
            record
                .active_sessions
                .iter()
                .map(|r| (r.provider.clone(), r.session_id.clone()))
                .collect::<Vec<_>>()
        })
    });
    let session_count = Memo::new(move |_| decoded.with(|record| record.active_sessions.len()));
    let is_demo_mode = Memo::new(move |_| decoded.with(|record| record.live_summary.is_demo_mode));
    view! {
            <Section title="Active playback sessions">
                <div class="space-y-4">
                    {move || {
                        // A summary of nothing says nothing: stat tiles render only
                        // while there are active sessions to summarise.
                        summary_stats.get().map(|st| {
                            let updated = fmt_time(context, &st.updated_at);
                            let mut state_parts: Vec<String> = Vec::new();
                            if st.playing_count > 0 {
                                state_parts.push(tt_with(
                                    context,
                                    "{playing} playing",
                                    &[("playing", &st.playing_count.to_string())],
                                ));
                            }
                            if st.paused_count > 0 {
                                state_parts.push(tt_with(
                                    context,
                                    "{paused} paused",
                                    &[("paused", &st.paused_count.to_string())],
                                ));
                            }
                            if st.buffering_count > 0 {
                                state_parts.push(tt_with(
                                    context,
                                    "{buffering} buffering",
                                    &[("buffering", &st.buffering_count.to_string())],
                                ));
                            }
                            let show_bw_tile = st.total_bandwidth_mbps.is_some()
                                || st.active_session_bytes.is_some();
                            let bw_text = st
                                .total_bandwidth_mbps
                                .map(|v| format!("{v:.1} Mbps"))
                                .unwrap_or_else(|| "—".to_string());
                            let bytes_sub = st.active_session_bytes.map(|b| {
                                tt_with(
                                    context,
                                    "{bytes} transferred",
                                    &[("bytes", &crate::tabs::settings::bytes(b))],
                                )
                            });
                            let net_text = match (st.lan_streams, st.wan_streams) {
                                (Some(lan), Some(wan)) => Some(tt_with(
                                    context,
                                    "{lan} LAN / {wan} WAN",
                                    &[
                                        ("lan", &lan.to_string()),
                                        ("wan", &wan.to_string()),
                                    ],
                                )),
                                _ => None,
                            };
                            let transcode_main = format_transcode_engine_headline(context, &st);
                            let transcode_sub_parts =
                                format_transcode_engine_sub_parts(context, &st);
                            let dp = st.direct_play;
                            let ds = st.direct_stream;
                            let tc = st.transcode;
                            let tile_count = 3
                                + usize::from(show_bw_tile)
                                + usize::from(net_text.is_some());
                            let summary_grid_cls = match tile_count {
                                5 => "af-hairline-grid af-live-summary-grid grid-cols-2 xl:grid-cols-5",
                                4 => "af-hairline-grid af-live-summary-grid grid-cols-2 xl:grid-cols-4",
                                _ => "af-hairline-grid af-live-summary-grid grid-cols-2 lg:grid-cols-3",
                            };
                            let row_cls = |count: i64| {
                                if count == 0 {
                                    "flex items-center gap-1.5 af-method-row-zero"
                                } else {
                                    "flex items-center gap-1.5"
                                }
                            };
                            view! {
                                <div class="space-y-2">
                                    {(!updated.is_empty() && updated != "—").then(|| view! {
                                        <p class="text-xs text-slate-400 tabular-nums" role="status">
                                            {tt_with(context, "Updated {updated}", &[("updated", &updated)])}
                                        </p>
                                    })}
                                    <section
                                        class=summary_grid_cls
                                        data-tiles=tile_count.to_string()
                                        role="region"
                                        aria-label=tt(context, "Live playback summary")
                                    >
                                        <div class="af-tile af-live-summary-tile">
                                            <p class="af-caps">{tt(context, "Active streams")}</p>
                                            <p
                                                class="text-xl font-semibold tabular-nums mt-1"
                                                data-testid="live-summary-active"
                                            >
                                                {st.active_count}
                                            </p>
                                            {(!state_parts.is_empty()).then(|| view! {
                                                <div class="af-fact-dd text-xs text-slate-400 tabular-nums mt-0.5">
                                                    <div class="af-fact-line">
                                                        {state_parts
                                                            .into_iter()
                                                            .map(|part| {
                                                                let tip = part.clone();
                                                                view! {
                                                                    <span class="af-fact-token" title=tip>
                                                                        <span class="af-fact-token-text">{part}</span>
                                                                    </span>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                </div>
                                            })}
                                        </div>
                                        <div class="af-tile af-live-summary-tile">
                                            <p class="af-caps">{tt(context, "Play methods")}</p>
                                            <ul class="mt-1 space-y-0.5 text-xs tabular-nums">
                                                <li class=row_cls(dp)>
                                                    <span class="af-method-dot" data-method="direct-play" aria-hidden="true"></span>
                                                    <span>{format!("{dp} {}", tt(context, "Direct Play"))}</span>
                                                </li>
                                                <li class=row_cls(ds)>
                                                    <span class="af-method-dot" data-method="direct-stream" aria-hidden="true"></span>
                                                    <span>{format!("{ds} {}", tt(context, "Direct Stream"))}</span>
                                                </li>
                                                <li class=row_cls(tc)>
                                                    <span class="af-method-dot" data-method="transcode" aria-hidden="true"></span>
                                                    <span>{format!("{tc} {}", tt(context, "Transcode"))}</span>
                                                </li>
                                            </ul>
                                        </div>
                                        {show_bw_tile.then(|| view! {
                                            <div class="af-tile af-live-summary-tile">
                                                <p class="af-caps">{tt(context, "Total bandwidth")}</p>
                                                <p class="text-xl font-semibold tabular-nums mt-1">{bw_text}</p>
                                                {bytes_sub.map(|sub| view! {
                                                    <p class="text-xs text-slate-400 tabular-nums mt-0.5">{sub}</p>
                                                })}
                                            </div>
                                        })}
                                        {net_text.map(|net| view! {
                                            <div class="af-tile af-live-summary-tile">
                                                <p class="af-caps">{tt(context, "Network")}</p>
                                                <p class="text-xl font-semibold tabular-nums mt-1">{net}</p>
                                            </div>
                                        })}
                                        <div class="af-tile af-live-summary-tile">
                                            <p class="af-caps">{tt(context, "Transcode engine")}</p>
                                            <p class="text-xl font-semibold tabular-nums mt-1">{transcode_main}</p>
                                            {(!transcode_sub_parts.is_empty()).then(|| view! {
                                                <div class="af-fact-dd text-xs text-slate-400 mt-0.5">
                                                    <div class="af-fact-line">
                                                        {transcode_sub_parts
                                                            .into_iter()
                                                            .map(|part| {
                                                                let tip = part.clone();
                                                                view! {
                                                                    <span class="af-fact-token" title=tip>
                                                                        <span class="af-fact-token-text">{part}</span>
                                                                    </span>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                </div>
                                            })}
                                        </div>
                                    </section>
                                </div>
                            }
                        })
                    }}
                    <Show when=move || is_demo_mode.get()>
                        <p class="af-notice af-notice-info text-sm">{move || tt(context, "Demo playback")}</p>
                    </Show>
                    {move || {
                        let issues = servers.with(|servers| servers.iter().filter_map(|server| {
                            let issue = server.connection_issue()?;
                            let name = if server.name.trim().is_empty() { fmt_label(&server.provider) } else { server.name.clone() };
                            Some(format!("{} · {}", name, tt(context, issue)))
                        }).collect::<Vec<_>>());
                        (!issues.is_empty()).then(|| view! {
                            <p class="af-notice af-notice-warn text-sm" role="status">{issues.join(" / ")}</p>
                        })
                    }}
                    <div
                        class=active_sessions_grid_class()
                        data-count=move || session_count.get().to_string()
                    >
                        <For
                            each=move || session_keys.get()
                            key=|key| key.clone()
                            children=move |(provider, id)| {
                                let session = Memo::new(move |_| {
                                    decoded.with(|record| {
                                        record
                                            .active_sessions
                                            .iter()
                                            .find(|s| s.session_id == id && s.provider == provider)
                                            .cloned()
                                            .unwrap_or_default()
                                    })
                                });
                                view! {
                                    <LiveSession
                                        session
                                        raw_dashboard=dashboard.data
                                        servers
                                        on_inspect=inspect
                                    />
                                }
                            }
                        />
                    </div>
                    <Show when=move || {
                        !dashboard.loading.get()
                            && dashboard.error.with(Option::is_none)
                            && !dashboard.data.with(Value::is_null)
                            && decoded.with(|d| d.active_sessions.is_empty())
                    }>
                        <EmptyState
                            title="No active playback sessions"
                            description="Live sessions refresh every five seconds while this page is visible."
                        />
                    </Show>
                </div>
            </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_artwork_url_uses_session_or_unambiguous_server_and_rejects_ambiguous_or_unsafe() {
        let servers = vec![ProviderStatus {
            provider: "jellyfin".into(),
            server_id: "srv-jf-1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let mut session = PlaybackSession {
            provider: "jellyfin".into(),
            has_artwork: true,
            artwork_item_id: "item 123".into(),
            ..Default::default()
        };
        assert_eq!(
            session_artwork_url(&session, &servers).as_deref(),
            Some("/api/v1/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=srv-jf-1")
        );

        let ambiguous_servers = vec![
            ProviderStatus {
                provider: "jellyfin".into(),
                server_id: "srv-jf-1".into(),
                status: "connected".into(),
                ..Default::default()
            },
            ProviderStatus {
                provider: "jellyfin".into(),
                server_id: "srv-jf-2".into(),
                status: "connected".into(),
                ..Default::default()
            },
        ];
        // Multiple servers for the same provider without session.server_id -> ambiguous.
        assert_eq!(session_artwork_url(&session, &ambiguous_servers), None);

        // Explicit session.server_id resolves ambiguity cleanly.
        session.server_id = "explicit-srv".into();
        assert_eq!(
            session_artwork_url(&session, &ambiguous_servers).as_deref(),
            Some(
                "/api/v1/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=explicit-srv"
            )
        );

        // Missing server_id with no matching server or empty server_id cannot infer unambiguously.
        session.server_id.clear();
        assert_eq!(session_artwork_url(&session, &[]), None);
        assert_eq!(
            session_artwork_url(
                &session,
                &[ProviderStatus {
                    provider: "jellyfin".into(),
                    server_id: String::new(),
                    status: "unconfigured".into(),
                    ..Default::default()
                }],
            ),
            None
        );

        for bad in ["", "../secret", "a/b", "a\\b"] {
            session.artwork_item_id = bad.into();
            assert_eq!(session_artwork_url(&session, &servers), None, "{bad}");
        }

        session.artwork_item_id = "ok-1".into();
        session.has_artwork = false;
        assert_eq!(session_artwork_url(&session, &servers), None);

        session.has_artwork = true;
        session.provider = "plex".into();
        let plex_servers = vec![ProviderStatus {
            provider: "plex".into(),
            server_id: "srv-plex-1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        assert_eq!(
            session_artwork_url(&session, &plex_servers).as_deref(),
            Some("/api/v1/auth/streaming/artwork/ok-1?provider=plex&serverId=srv-plex-1")
        );

        session.provider = "demo".into();
        assert_eq!(session_artwork_url(&session, &servers), None);
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn scoped_artwork_url_routes_active_peer_and_preserves_encoded_validation() {
        let _guard = ActiveServerGuard::new(Some("media-2"));
        let servers = vec![ProviderStatus {
            provider: "jellyfin".into(),
            server_id: "srv/jf 1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let mut session = PlaybackSession {
            provider: "Jellyfin".into(),
            has_artwork: true,
            artwork_item_id: "item 123".into(),
            ..Default::default()
        };
        assert_eq!(
            session_artwork_url(&session, &servers).as_deref(),
            Some(
                "/api/v1/peers/media-2/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=srv%2Fjf%201"
            )
        );

        for bad in ["", "../secret", "a/b", "a\\b"] {
            session.artwork_item_id = bad.into();
            assert_eq!(session_artwork_url(&session, &servers), None, "{bad}");
        }
        session.artwork_item_id = "ok-1".into();
        session.provider = "demo".into();
        assert_eq!(session_artwork_url(&session, &servers), None);
    }

    #[test]
    fn demo_controls_and_submission_guard_reject_stale_and_unprivileged_state() {
        let unconfigured = vec![ProviderStatus {
            provider: "jellyfin".into(),
            status: "unconfigured".into(),
            ..Default::default()
        }];
        let connected = vec![ProviderStatus {
            provider: "jellyfin".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let emby_connected = vec![ProviderStatus {
            provider: "emby".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let plex_connected = vec![ProviderStatus {
            provider: "plex".into(),
            status: "connected".into(),
            ..Default::default()
        }];

        assert!(!demo_controls_visible(false, &unconfigured, false));
        assert!(!demo_controls_visible(false, &unconfigured, true));
        assert!(demo_controls_visible(true, &unconfigured, false));
        assert!(!demo_controls_visible(true, &connected, false));
        assert!(!demo_controls_visible(true, &emby_connected, false));
        assert!(!demo_controls_visible(true, &plex_connected, false));
        assert!(demo_controls_visible(true, &connected, true));

        assert!(!demo_action_confirmed("seed", ""));
        assert!(!demo_action_confirmed("seed", "CLEAR"));
        assert!(demo_action_confirmed("seed", "SEED"));
        assert!(!demo_action_confirmed("clear", "SEED"));
        assert!(demo_action_confirmed("clear", " CLEAR "));
        assert!(!demo_action_confirmed("other", "SEED"));

        assert_eq!(
            demo_submission_block_reason(true, true, false, &unconfigured, false, "seed"),
            None
        );
        assert_eq!(
            demo_submission_block_reason(true, true, false, &unconfigured, true, "clear"),
            None
        );
        assert!(
            demo_submission_block_reason(false, true, false, &unconfigured, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, false, false, &unconfigured, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, true, &unconfigured, false, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, true, &unconfigured, true, "clear").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &connected, false, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &emby_connected, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &plex_connected, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &unconfigured, true, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &unconfigured, false, "clear")
                .is_some()
        );
    }

    #[test]
    fn session_media_context_and_drawer_subtitle_format_movies_audio_and_episodes() {
        let movie = PlaybackSession {
            user_name: "alice".into(),
            item_name: "Inception".into(),
            item_type: "Movie".into(),
            state: "playing".into(),
            ..Default::default()
        };
        assert_eq!(session_media_context("en", &movie), "Movie");

        let audio = PlaybackSession {
            user_name: "bob".into(),
            item_name: "Track 1".into(),
            item_type: "Audio".into(),
            state: "paused".into(),
            ..Default::default()
        };
        assert_eq!(session_media_context("en", &audio), "Audio");

        let episode = PlaybackSession {
            user_name: "carol".into(),
            item_name: "Pilot".into(),
            item_type: "Episode".into(),
            series_name: "Andor".into(),
            season_number: "1".into(),
            episode_number: "3".into(),
            state: "playing".into(),
            ..Default::default()
        };
        assert_eq!(session_media_context("en", &episode), "Andor · S1 E3");
        assert_eq!(
            session_episode_subtitle(&json!({
                "seriesName": "Deep Relay",
                "seasonNumber": "1",
                "episodeNumber": "4"
            })),
            "Deep Relay · S1 E4"
        );
        assert_eq!(session_episode_subtitle(&json!({"itemType": "Movie"})), "");
    }

    #[test]
    fn buffer_ahead_geometry_and_formatting_handle_direct_play_clamps_and_fallback() {
        assert_eq!(format_buffer_ahead(0.0), "+0s");
        assert_eq!(format_buffer_ahead(45.0), "+45s");
        assert_eq!(format_buffer_ahead(134.0), "+2m 14s");
        assert_eq!(format_buffer_ahead(120.0), "+2m");
        assert_eq!(format_buffer_ahead(3900.0), "+1h 5m");
        assert_eq!(format_playback_clock(266.0), "4:26");
        assert_eq!(format_playback_clock(5240.0), "1:27:20");

        // Allowlist: only transcode / direct stream variants support a server buffer
        for allowed in [
            "Transcode",
            "transcoding",
            "DirectStream",
            "direct_stream",
            "direct stream",
        ] {
            assert!(supports_server_buffer_method(allowed), "{allowed}");
        }
        for denied in ["DirectPlay", "", "Unknown", "direct_play"] {
            assert!(!supports_server_buffer_method(denied), "{denied}");
        }

        // DirectPlay and empty play method never produce a buffer segment
        let dp = PlaybackSession {
            play_method: "DirectPlay".into(),
            progress_pct: Some(50.0),
            position_secs: Some(1000.0),
            duration_secs: Some(2000.0),
            buffered_secs: Some(200.0),
            ..Default::default()
        };
        assert_eq!(effective_buffered_secs(&dp), None);
        assert_eq!(session_buffer_geometry(&dp), (50.0, None));

        let empty_method = PlaybackSession {
            play_method: String::new(),
            progress_pct: Some(50.0),
            position_secs: Some(1000.0),
            duration_secs: Some(2000.0),
            buffered_secs: Some(200.0),
            ..Default::default()
        };
        assert_eq!(effective_buffered_secs(&empty_method), None);

        // Transcode with explicit buffered_secs
        let tc = PlaybackSession {
            play_method: "Transcode".into(),
            progress_pct: Some(50.0),
            position_secs: Some(1000.0),
            duration_secs: Some(2000.0),
            buffered_secs: Some(200.0),
            ..Default::default()
        };
        assert_eq!(effective_buffered_secs(&tc), Some(200.0));
        let (playhead, seg) = session_buffer_geometry(&tc);
        assert_eq!(playhead, 50.0);
        assert_eq!(seg, Some((50.0, 10.0)));

        // Clamp when buffered_secs exceeds remaining duration
        let near_end = PlaybackSession {
            play_method: "Transcode".into(),
            progress_pct: Some(95.0),
            position_secs: Some(1900.0),
            duration_secs: Some(2000.0),
            buffered_secs: Some(500.0),
            ..Default::default()
        };
        assert_eq!(effective_buffered_secs(&near_end), Some(100.0));
        assert_eq!(
            session_buffer_geometry(&near_end),
            (95.0, Some((95.0, 5.0)))
        );

        // Short active buffer uses minimum visible segment width clamped to remaining width
        let tiny_buf = PlaybackSession {
            play_method: "Transcode".into(),
            progress_pct: Some(40.0),
            position_secs: Some(1600.0),
            duration_secs: Some(4000.0),
            buffered_secs: Some(10.0),
            ..Default::default()
        };
        assert_eq!(
            session_buffer_geometry(&tiny_buf),
            (40.0, Some((40.0, MIN_BUFFER_SEGMENT_PCT)))
        );

        // Older peer fallback using transcode_progress_pct without buffered_secs
        let legacy = PlaybackSession {
            play_method: "Transcode".into(),
            progress_pct: Some(50.0),
            position_secs: Some(1000.0),
            duration_secs: Some(2000.0),
            transcode_progress_pct: Some(65.0),
            ..Default::default()
        };
        assert_eq!(effective_buffered_secs(&legacy), Some(300.0));
    }

    #[test]
    fn live_session_helpers_format_pipelines_burn_in_hw_rate_speed_grid_and_summary() {
        assert_eq!(
            format_codec_pipeline("hevc", "h264", Some(false)),
            "HEVC → H.264"
        );
        assert_eq!(format_codec_pipeline("HEVC", "H264", Some(true)), "HEVC");
        assert_eq!(
            format_codec_pipeline("eac3", "aac", Some(false)),
            "E-AC-3 → AAC"
        );
        assert_eq!(format_codec_pipeline("AAC", "AAC", Some(false)), "AAC");
        assert_eq!(format_container_pipeline("mkv", "ts"), "MKV → TS");
        assert_eq!(format_container_pipeline("mkv", "mkv"), "MKV");

        assert_eq!(format_audio_layout("Stereo", "2"), "Stereo (2ch)");
        assert_eq!(format_audio_layout("7.1 Atmos", "8"), "7.1 Atmos");
        assert_eq!(format_audio_layout("", "6"), "6ch");
        assert_eq!(format_audio_layout("", "0"), "");

        // Hardware acceleration semantics (Contract 2)
        for sw in ["", "  ", "none", "None", "software", "SW", "cpu", "CPU"] {
            assert!(!is_hardware_accel(sw), "{sw}");
        }
        for hw in ["NVENC", "vaapi", "qsv", "VideoToolbox"] {
            assert!(is_hardware_accel(hw), "{hw}");
        }

        // Paused session keeps bitrate in same slot (F2)
        let paused = PlaybackSession {
            state: "paused".into(),
            bandwidth_mbps: "0".into(),
            bitrate_bps: "6400000".into(),
            ..Default::default()
        };
        assert_eq!(session_card_rate(&paused).as_deref(), Some("6.4 Mbps"));

        // Transcode speed filters rounds-to-zero and negatives, prefers speed over FPS,
        // and ignores transcode_fps on Plex (OR6/F12)
        let plex = PlaybackSession {
            provider: "plex".into(),
            transcode_speed: Some(4.2),
            transcode_fps: Some(4.2),
            ..Default::default()
        };
        assert_eq!(
            format_transcode_speed(&plex),
            Some((
                "Transcode speed",
                TranscodeRateDisplay::Multiplier("4.2×".to_string())
            ))
        );
        let old_plex = PlaybackSession {
            provider: "plex".into(),
            transcode_speed: None,
            transcode_fps: Some(4.2),
            ..Default::default()
        };
        assert_eq!(format_transcode_speed(&old_plex), None);
        let jellyfin_fps = PlaybackSession {
            provider: "jellyfin".into(),
            transcode_speed: None,
            transcode_fps: Some(31.4),
            ..Default::default()
        };
        assert_eq!(
            format_transcode_speed(&jellyfin_fps),
            Some((
                "Transcode FPS",
                TranscodeRateDisplay::Fps("31 fps".to_string())
            ))
        );
        let zero_speed = PlaybackSession {
            provider: "jellyfin".into(),
            transcode_speed: Some(0.01),
            transcode_fps: Some(0.04),
            ..Default::default()
        };
        assert_eq!(format_transcode_speed(&zero_speed), None);
        let low_fps = PlaybackSession {
            provider: "jellyfin".into(),
            transcode_speed: None,
            transcode_fps: Some(5.6),
            ..Default::default()
        };
        assert_eq!(
            format_transcode_speed(&low_fps),
            Some((
                "Transcode FPS",
                TranscodeRateDisplay::Fps("5.6 fps".to_string())
            ))
        );
        assert_eq!(format_transcode_fps(9.96).as_deref(), Some("10 fps"));
        assert_eq!(format_transcode_fps(10.0).as_deref(), Some("10 fps"));
        assert_eq!(format_transcode_fps(31.4).as_deref(), Some("31 fps"));
        assert_eq!(format_transcode_fps(0.04), None);

        let neg_speed = PlaybackSession {
            provider: "jellyfin".into(),
            transcode_speed: Some(-2.0),
            transcode_fps: Some(-5.0),
            ..Default::default()
        };
        assert_eq!(format_transcode_speed(&neg_speed), None);

        // OC3-F5: subtitle burn-in requires video transcode (!is_video_direct) or explicit SubtitleBurnIn
        let burn_sess = PlaybackSession {
            play_method: "Transcode".into(),
            is_video_direct: Some(false),
            transcode_reasons: vec!["SubtitleCodecNotSupported".into()],
            ..Default::default()
        };
        assert!(has_subtitle_burn_in(&burn_sess));
        let ds_sub_sess = PlaybackSession {
            play_method: "DirectStream".into(),
            transcode_reasons: vec!["SubtitleCodecNotSupported".into()],
            ..Default::default()
        };
        assert!(!has_subtitle_burn_in(&ds_sub_sess));
        let audio_only_sub_sess = PlaybackSession {
            play_method: "Transcode".into(),
            is_video_direct: Some(true),
            transcode_reasons: vec!["SubtitleCodecNotSupported".into()],
            ..Default::default()
        };
        assert!(!has_subtitle_burn_in(&audio_only_sub_sess));
        let explicit_burn_in = PlaybackSession {
            play_method: "DirectStream".into(),
            transcode_reasons: vec!["SubtitleBurnIn".into()],
            ..Default::default()
        };
        assert!(has_subtitle_burn_in(&explicit_burn_in));
        assert!(!has_subtitle_burn_in(&PlaybackSession::default()));

        // FR4C-N6: media context and origin tokens are built from structured fields
        // without splitting display strings on '·' (titles/names like "WALL·E" stay intact).
        let multi_origin = PlaybackSession {
            client_name: "Plex Web".into(),
            app_version: "4.142.1".into(),
            device_name: "Firefox · Workstation".into(),
            server_name: "Atlas Plex".into(),
            series_name: "Orbital Drift".into(),
            season_number: "2".into(),
            episode_number: "7".into(),
            ..Default::default()
        };
        assert_eq!(
            session_media_context_parts("en", &multi_origin),
            vec!["Orbital Drift", "S2 E7"]
        );
        assert_eq!(
            session_origin_tokens(&multi_origin),
            vec!["Plex Web 4.142.1", "Firefox · Workstation", "Atlas Plex"]
        );

        let walle = PlaybackSession {
            client_name: "WALL·E Player".into(),
            app_version: "1.0".into(),
            device_name: "WALL·E TV".into(),
            server_name: "Axiom·Core".into(),
            series_name: "WALL·E".into(),
            season_number: "1".into(),
            episode_number: "2".into(),
            ..Default::default()
        };
        assert_eq!(
            session_media_context_parts("en", &walle),
            vec!["WALL·E", "S1 E2"]
        );
        assert_eq!(
            session_origin_tokens(&walle),
            vec!["WALL·E Player 1.0", "WALL·E TV", "Axiom·Core"]
        );
        assert_eq!(
            session_episode_subtitle_parts(&json!({
                "seriesName": "WALL·E",
                "seasonNumber": "1",
                "episodeNumber": "2"
            })),
            vec!["WALL·E", "S1 E2"]
        );

        assert!(active_sessions_grid_class().contains("af-sessions-grid"));

        let dashboard = Dashboard {
            active_sessions: vec![
                PlaybackSession {
                    play_method: "DirectPlay".into(),
                    state: "playing".into(),
                    is_lan: Some(true),
                    ..Default::default()
                },
                PlaybackSession {
                    play_method: "Transcode".into(),
                    state: "playing".into(),
                    hw_accel: "NVENC".into(),
                    is_lan: Some(false),
                    ..Default::default()
                },
                PlaybackSession {
                    play_method: "Transcode".into(),
                    state: "paused".into(),
                    hw_accel: "software".into(),
                    is_lan: Some(false),
                    ..Default::default()
                },
                PlaybackSession {
                    play_method: "DirectStream".into(),
                    state: String::new(),
                    hw_accel: "VAAPI".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let stats = compute_live_summary_stats(&dashboard);
        assert_eq!(stats.active_count, 4);
        // Empty state must NOT be counted as playing (O9)
        assert_eq!(stats.playing_count, 2);
        assert_eq!(stats.paused_count, 1);
        assert_eq!(stats.direct_play, 1);
        assert_eq!(stats.direct_stream, 1);
        assert_eq!(stats.transcode, 2);
        // Missing bandwidth must remain None, never invented as 0.0 Mbps (O9)
        assert_eq!(stats.total_bandwidth_mbps, None);
        assert_eq!(stats.lan_streams, Some(1));
        assert_eq!(stats.wan_streams, Some(2));
        assert_eq!(stats.hw_transcodes, 1);
        assert_eq!(stats.sw_transcodes, 1);
        assert_eq!(stats.hw_engines, vec!["NVENC"]);

        // Server-provided summary counters take precedence when present (Opus test gap)
        let server_summary_dash = Dashboard {
            active_sessions: vec![PlaybackSession {
                play_method: "Transcode".into(),
                state: "playing".into(),
                hw_accel: "NVENC".into(),
                ..Default::default()
            }],
            live_summary: crate::tabs::contracts::StreamingSummaryContract {
                active_sessions: Some(3.0),
                direct_play: Some(1.0),
                direct_stream: Some(1.0),
                transcode: Some(1.0),
                total_bandwidth_mbps: Some(74.5),
                active_session_bytes: Some(8_589_934_592.0),
                lan_streams: Some(2.0),
                wan_streams: Some(1.0),
                hw_transcode_count: Some(1.0),
                sw_transcode_count: Some(0.0),
                updated_at: "2026-12-01T20:00:00Z".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let srv_stats = compute_live_summary_stats(&server_summary_dash);
        assert_eq!(srv_stats.direct_play, 1);
        assert_eq!(srv_stats.direct_stream, 1);
        assert_eq!(srv_stats.transcode, 1);
        assert_eq!(srv_stats.total_bandwidth_mbps, Some(74.5));
        assert_eq!(srv_stats.active_session_bytes, Some(8_589_934_592.0));
        assert_eq!(srv_stats.lan_streams, Some(2));
        assert_eq!(srv_stats.wan_streams, Some(1));
        assert_eq!(srv_stats.hw_transcodes, 1);
        assert_eq!(srv_stats.sw_transcodes, 0);
        assert_eq!(srv_stats.updated_at, "2026-12-01T20:00:00Z");
    }

    #[test]
    fn detail_value_and_labels_cover_redaction_buffer_guard_codecs_units_and_observed_start() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());

            let transcode_row = json!({
                "sessionId": "s-1",
                "ipAddress": "198.51.100.89",
                "isLan": false,
                "state": "paused",
                "playMethod": "Transcode",
                "hwAccel": "software",
                "container": "mkv",
                "targetContainer": "ts",
                "videoCodec": "hevc",
                "targetVideoCodec": "h264",
                "audioCodec": "eac3",
                "targetAudioCodec": "aac",
                "audioLayout": "Stereo",
                "audioChannels": "2",
                "subtitleCodec": "ASS",
                "subtitleLanguage": "ENG",
                "transcodeReasons": ["SubtitleCodecNotSupported"],
                "bufferedSecs": 134.0,
                "transcodeSpeed": 4.2,
                "transcodeFps": 4.2,
                "bitrateBps": "6400000",
                "bandwidthMbps": "0",
                "positionSecs": 1440.0,
                "durationSecs": 3000.0,
                "startedAt": "2026-12-01T17:33:00Z",
                "startedAtObserved": false
            });

            // Non-admin user: ipAddress is redacted
            context
                .user
                .set(Some(json!({"id": 2, "username": "viewer", "role": "user"})));
            assert_eq!(detail_value(context, &transcode_row, "ipAddress"), "");

            // Admin user: ipAddress is visible
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            assert_eq!(
                detail_value(context, &transcode_row, "ipAddress"),
                "198.51.100.89"
            );

            // Network, state, engine, codecs, containers, audio merge, subtitles
            assert_eq!(detail_value(context, &transcode_row, "isLan"), "WAN");
            assert_eq!(detail_value(context, &transcode_row, "state"), "Paused");
            assert_eq!(detail_value(context, &transcode_row, "hwAccel"), "Software");
            assert_eq!(detail_value(context, &transcode_row, "videoCodec"), "HEVC");
            assert_eq!(
                detail_value(context, &transcode_row, "targetVideoCodec"),
                "H.264"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "audioCodec"),
                "E-AC-3"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "targetAudioCodec"),
                "AAC"
            );
            assert_eq!(detail_value(context, &transcode_row, "container"), "MKV");
            assert_eq!(
                detail_value(context, &transcode_row, "targetContainer"),
                "TS"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "audioLayout"),
                "Stereo (2ch)"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "subtitleDelivery"),
                "Burn-in"
            );

            // Buffer ahead on Transcode + fallback on malformed/negative/DirectPlay (N9 + Contract 3)
            assert_eq!(
                detail_value(context, &transcode_row, "bufferedSecs"),
                "+2m 14s"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"playMethod": "Transcode", "bufferedSecs": "bad"}),
                    "bufferedSecs"
                ),
                ""
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"playMethod": "Transcode", "bufferedSecs": -10}),
                    "bufferedSecs"
                ),
                ""
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"playMethod": "DirectPlay", "bufferedSecs": 120}),
                    "bufferedSecs"
                ),
                ""
            );

            // Speed hides duplicate FPS (O3/N1); FPS shown when no speed; Plex ignores FPS (OR6);
            // FS5: FPS >= 10 formats as integer everywhere, < 10 with 1 decimal.
            assert_eq!(
                detail_value(context, &transcode_row, "transcodeSpeed"),
                "4.2×"
            );
            assert_eq!(detail_value(context, &transcode_row, "transcodeFps"), "");
            assert_eq!(
                detail_value(
                    context,
                    &json!({"provider": "jellyfin", "transcodeFps": 31.4}),
                    "transcodeFps"
                ),
                "31 fps"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"provider": "jellyfin", "transcodeFps": 5.6}),
                    "transcodeFps"
                ),
                "5.6 fps"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"provider": "plex", "transcodeFps": 4.2}),
                    "transcodeFps"
                ),
                ""
            );

            // NR3: drawer bufferedSecs uses effective_buffered_secs (fallback + remaining clamp)
            assert_eq!(
                detail_value(
                    context,
                    &json!({
                        "playMethod": "Transcode",
                        "positionSecs": 1000,
                        "durationSecs": 2000,
                        "transcodeProgressPct": 65.0
                    }),
                    "bufferedSecs"
                ),
                "+5m"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({
                        "playMethod": "Transcode",
                        "positionSecs": 1900,
                        "durationSecs": 2000,
                        "bufferedSecs": 5000
                    }),
                    "bufferedSecs"
                ),
                "+1m 40s"
            );

            // Unified unit family for Bandwidth & Bitrate (F2) and clock format for Position & Duration (F6)
            assert_eq!(
                detail_value(context, &transcode_row, "bitrateBps"),
                "6.4 Mbps"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "bandwidthMbps"),
                "0.0 Mbps"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "positionSecs"),
                "24:00"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "durationSecs"),
                "50:00"
            );

            // FN9 labels & combined pipelines + Contract 9 resolution_label
            assert_eq!(detail_label(context, "bitrateBps"), "Stream bitrate");
            assert_eq!(detail_label(context, "bandwidthMbps"), "Current throughput");
            assert_eq!(
                detail_value(context, &transcode_row, "videoCodecPipeline"),
                "HEVC → H.264"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "audioCodecPipeline"),
                "E-AC-3 → AAC"
            );
            assert_eq!(
                detail_value(context, &transcode_row, "containerPipeline"),
                "MKV → TS"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"videoResolution": "2160p HDR10"}),
                    "videoResolution"
                ),
                "4K UHD"
            );

            // DirectStream never shows HW engine (Contract 2)
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-ds", "playMethod": "DirectStream", "hwAccel": "VAAPI"}),
                    "hwAccel"
                ),
                ""
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-hw", "playMethod": "Transcode", "hwAccel": "nvenc"}),
                    "hwAccel"
                ),
                "HW · NVENC"
            );
            // Contract 8 (OR2/NR1/FC3): live session with empty hwAccel -> Software;
            // history row (no sessionId) omits empty hwAccel, shows explicit sentinels as Software.
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-sw", "playMethod": "Transcode", "hwAccel": ""}),
                    "hwAccel"
                ),
                "Software"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 77, "playMethod": "Transcode"}),
                    "hwAccel"
                ),
                ""
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 77, "playMethod": "Transcode", "hwAccel": ""}),
                    "hwAccel"
                ),
                ""
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 77, "playMethod": "Transcode", "hwAccel": "software"}),
                    "hwAccel"
                ),
                "Software"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 77, "playMethod": "Transcode", "hwAccel": "cpu"}),
                    "hwAccel"
                ),
                "Software"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 77, "playMethod": "Transcode", "hwAccel": "nvenc"}),
                    "hwAccel"
                ),
                "HW · NVENC"
            );

            // Unobserved live start is labelled "First seen"; observed start keeps "Started at" (Contract 1)
            assert_eq!(
                detail_label_for_row(context, &transcode_row, "startedAt"),
                "First seen"
            );
            let observed_row = json!({
                "sessionId": "s-2",
                "startedAt": "2026-12-01T17:33:00Z",
                "startedAtObserved": true
            });
            assert_eq!(
                detail_label_for_row(context, &observed_row, "startedAt"),
                "Started at"
            );

            // NR4/FC2 + OR15 + FC11: live drawer resolution, raw JSON preservation, integer formatting
            let snapshot = json!({
                "provider": "jellyfin",
                "sessionId": "s-live",
                "state": "playing",
                "supportsMediaControl": true,
                "positionSecs": 425.0,
                "sessionDataBytes": 16401000000.0
            });
            let raw_dash = json!({
                "activeSessions": [{
                    "provider": "jellyfin",
                    "sessionId": "s-live",
                    "state": "paused",
                    "supportsMediaControl": true,
                    "positionSecs": 450
                }]
            });
            let resolved_raw = resolve_drawer_raw_row(&snapshot, &raw_dash);
            assert_eq!(resolved_raw["state"], "paused");
            assert_eq!(resolved_raw["positionSecs"], 450);
            assert!(resolved_raw.get("ipAddress").is_none());

            let active_list = vec![PlaybackSession {
                provider: "jellyfin".into(),
                session_id: "s-live".into(),
                state: "paused".into(),
                supports_media_control: true,
                ..Default::default()
            }];
            let resolved_live = resolve_drawer_session(&snapshot, &active_list);
            assert_eq!(resolved_live.state, "paused");
            let resolved_fallback = resolve_drawer_session(&snapshot, &[]);
            assert_eq!(resolved_fallback.state, "playing");

            // FC11: whole-number floats render as integers in tooltips and metadata
            assert_eq!(
                format_tooltip_raw_value(&json!(16401000000.0)),
                "16401000000"
            );
            assert_eq!(format_tooltip_raw_value(&json!(425.0)), "425");
            assert_eq!(format_tooltip_raw_value(&json!(31.4)), "31.4");
            let cleaned = clean_json_integers(&snapshot);
            assert_eq!(cleaned["positionSecs"].to_string(), "425");
            assert_eq!(cleaned["sessionDataBytes"].to_string(), "16401000000");

            // Contracts 12 & 13: audio-only transcode, literal "unknown", literal "HW"
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-ao", "playMethod": "Transcode", "isVideoDirect": true, "hwAccel": "audio-only"}),
                    "hwAccel"
                ),
                "Audio only"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 88, "playMethod": "Transcode", "hwAccel": "audio-only"}),
                    "hwAccel"
                ),
                "Audio only"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-unk", "playMethod": "Transcode", "hwAccel": "unknown"}),
                    "hwAccel"
                ),
                "Software"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"id": 89, "playMethod": "Transcode", "hwAccel": "unknown"}),
                    "hwAccel"
                ),
                "Unknown"
            );
            assert_eq!(
                detail_value(
                    context,
                    &json!({"sessionId": "s-plex-hw", "playMethod": "Transcode", "hwAccel": "HW"}),
                    "hwAccel"
                ),
                "HW"
            );

            // FS5: bufferedSecs lives in Transfer, not Transcode
            let transfer_keys = DETAIL_GROUPS
                .iter()
                .find(|(name, _)| *name == "Transfer")
                .map(|(_, keys)| *keys)
                .unwrap();
            let transcode_keys = DETAIL_GROUPS
                .iter()
                .find(|(name, _)| *name == "Transcode")
                .map(|(_, keys)| *keys)
                .unwrap();
            assert!(transfer_keys.contains(&"bufferedSecs"));
            assert!(!transcode_keys.contains(&"bufferedSecs"));

            // Contract 14 (NC4-1): Device hardware ID in Session group is admin-only,
            // matching ipAddress redaction (card deviceName remains visible to everyone).
            let session_keys = DETAIL_GROUPS
                .iter()
                .find(|(name, _)| *name == "Session")
                .map(|(_, keys)| *keys)
                .unwrap();
            assert!(session_keys.contains(&"deviceId"));
            assert_eq!(detail_label(context, "deviceId"), "Device ID");
            let dev_row = json!({"sessionId": "s-dev", "deviceId": "100012587 (G000X)"});
            context
                .user
                .set(Some(json!({"id": 2, "username": "viewer", "role": "user"})));
            assert_eq!(detail_value(context, &dev_row, "deviceId"), "");
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            assert_eq!(
                detail_value(context, &dev_row, "deviceId"),
                "100012587 (G000X)"
            );

            // OC3-F5 in drawer subtitleDelivery: DirectStream with SubtitleCodecNotSupported is Direct
            assert_eq!(
                detail_value(
                    context,
                    &json!({
                        "playMethod": "DirectStream",
                        "subtitleCodec": "SRT",
                        "subtitleLanguage": "ENG",
                        "transcodeReasons": ["SubtitleCodecNotSupported"]
                    }),
                    "subtitleDelivery"
                ),
                "Direct"
            );
        });
    }

    #[test]
    fn contracts_12_13_summary_stats_exclude_audio_only_and_unknown_from_hw() {
        let dashboard = Dashboard {
            active_sessions: vec![
                PlaybackSession {
                    play_method: "Transcode".into(),
                    state: "playing".into(),
                    is_video_direct: Some(true),
                    hw_accel: "audio-only".into(),
                    ..Default::default()
                },
                PlaybackSession {
                    play_method: "Transcode".into(),
                    state: "playing".into(),
                    hw_accel: "unknown".into(),
                    ..Default::default()
                },
                PlaybackSession {
                    play_method: "Transcode".into(),
                    state: "playing".into(),
                    hw_accel: "HW".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let stats = compute_live_summary_stats(&dashboard);
        assert_eq!(stats.transcode, 3);
        assert_eq!(stats.hw_transcodes, 1);
        assert_eq!(stats.sw_transcodes, 1);
        assert_eq!(stats.audio_only_transcodes, 1);
        assert!(stats.hw_engines.is_empty());
        assert_eq!(stats.hw_generic_count, 1);
    }

    #[test]
    fn engine_tile_reconciles_named_generic_sw_audio_and_older_peer_overcount() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());

            // FR4-N2 / FR4C-N5: 1 NVENC + 1 literal "HW" + 1 SW + 1 audio-only = 4 transcodes
            let six_dash = Dashboard {
                active_sessions: vec![
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        hw_accel: "NVENC".into(),
                        ..Default::default()
                    },
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        hw_accel: "HW".into(),
                        ..Default::default()
                    },
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "paused".into(),
                        hw_accel: "software".into(),
                        ..Default::default()
                    },
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        is_video_direct: Some(true),
                        hw_accel: "audio-only".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            let st = compute_live_summary_stats(&six_dash);
            assert_eq!(st.transcode, 4);
            assert_eq!(st.hw_transcodes, 2);
            assert_eq!(st.sw_transcodes, 1);
            assert_eq!(st.audio_only_transcodes, 1);
            assert_eq!(st.hw_engines, vec!["NVENC"]);
            assert_eq!(
                format_transcode_engine_sub_parts(context, &st),
                vec!["NVENC + 1 other HW", "1 Software CPU", "1 audio-only"]
            );

            // NC4-6: older peer over-counts audio-only inside sw (hw 1 + sw 1 + audio 1 = 3 > 2)
            // -> frontend prefers its own fallback counts (hw 1, sw 0, audio 1).
            let older_peer = Dashboard {
                active_sessions: vec![
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        hw_accel: "NVENC".into(),
                        ..Default::default()
                    },
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        is_video_direct: Some(true),
                        hw_accel: "audio-only".into(),
                        ..Default::default()
                    },
                ],
                live_summary: crate::tabs::contracts::StreamingSummaryContract {
                    transcode: Some(2.0),
                    hw_transcode_count: Some(1.0),
                    sw_transcode_count: Some(1.0),
                    ..Default::default()
                },
                ..Default::default()
            };
            let op_st = compute_live_summary_stats(&older_peer);
            assert_eq!(op_st.hw_transcodes, 1);
            assert_eq!(op_st.sw_transcodes, 0);
            assert_eq!(op_st.audio_only_transcodes, 1);
            assert_eq!(
                format_transcode_engine_sub_parts(context, &op_st),
                vec!["NVENC", "1 audio-only"]
            );

            // NC4-6: empty hw_engines with hw > 0 must NOT fall back to "Software CPU".
            let generic_hw_only = LiveSummaryStats {
                transcode: 1,
                hw_transcodes: 1,
                sw_transcodes: 0,
                audio_only_transcodes: 0,
                hw_engines: Vec::new(),
                hw_named_count: 0,
                hw_generic_count: 1,
                ..Default::default()
            };
            assert_eq!(
                format_transcode_engine_sub_parts(context, &generic_hw_only),
                vec!["1 HW"]
            );

            // Two sessions on the same named engine do not invent "+ 1 other HW".
            let two_nvenc = LiveSummaryStats {
                transcode: 2,
                hw_transcodes: 2,
                sw_transcodes: 0,
                audio_only_transcodes: 0,
                hw_engines: vec!["NVENC".into()],
                hw_named_count: 2,
                hw_generic_count: 0,
                ..Default::default()
            };
            assert_eq!(
                format_transcode_engine_sub_parts(context, &two_nvenc),
                vec!["NVENC"]
            );

            // FR5-N4: all-audio-only transcode headline reads "0 HW / 0 SW" with "1 audio-only"
            // sub-line (never "Audio only" + "1 audio-only").
            let audio_only = LiveSummaryStats {
                transcode: 1,
                hw_transcodes: 0,
                sw_transcodes: 0,
                audio_only_transcodes: 1,
                ..Default::default()
            };
            assert_eq!(
                format_transcode_engine_headline(context, &audio_only),
                "0 HW / 0 SW"
            );
            assert_eq!(
                format_transcode_engine_sub_parts(context, &audio_only),
                vec!["1 audio-only"]
            );

            // NC5-4: under-count fallback when server sends transcodeCount 2, hw 0, sw 0
            // while visible sessions account for 1 NVENC + 1 audio-only.
            let undercount_dash = Dashboard {
                active_sessions: vec![
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        hw_accel: "NVENC".into(),
                        ..Default::default()
                    },
                    PlaybackSession {
                        play_method: "Transcode".into(),
                        state: "playing".into(),
                        is_video_direct: Some(true),
                        hw_accel: "audio-only".into(),
                        ..Default::default()
                    },
                ],
                live_summary: crate::tabs::contracts::StreamingSummaryContract {
                    transcode: Some(2.0),
                    hw_transcode_count: Some(0.0),
                    sw_transcode_count: Some(0.0),
                    ..Default::default()
                },
                ..Default::default()
            };
            let uc_st = compute_live_summary_stats(&undercount_dash);
            assert_eq!(uc_st.hw_transcodes, 1);
            assert_eq!(uc_st.sw_transcodes, 0);
            assert_eq!(uc_st.audio_only_transcodes, 1);
            assert_eq!(
                format_transcode_engine_headline(context, &uc_st),
                "1 HW / 0 SW"
            );
            assert_eq!(
                format_transcode_engine_sub_parts(context, &uc_st),
                vec!["NVENC", "1 audio-only"]
            );

            // NC5-4: engines list is suppressed whenever hw_transcodes == 0.
            let zero_hw_with_engine = LiveSummaryStats {
                transcode: 1,
                hw_transcodes: 0,
                sw_transcodes: 0,
                audio_only_transcodes: 1,
                hw_engines: vec!["NVENC".into()],
                hw_named_count: 1,
                ..Default::default()
            };
            assert_eq!(
                format_transcode_engine_sub_parts(context, &zero_hw_with_engine),
                vec!["1 audio-only"]
            );

            // OC6-7: transcode > 0 with hw = sw = 0, no audio-only, and nothing reconciled
            // must NOT fall back to "Software CPU"; render no sub-line instead.
            let unreconciled_dash = Dashboard {
                active_sessions: vec![PlaybackSession {
                    play_method: "DirectPlay".into(),
                    state: "playing".into(),
                    ..Default::default()
                }],
                live_summary: crate::tabs::contracts::StreamingSummaryContract {
                    transcode: Some(2.0),
                    hw_transcode_count: Some(0.0),
                    sw_transcode_count: Some(0.0),
                    ..Default::default()
                },
                ..Default::default()
            };
            let ur_st = compute_live_summary_stats(&unreconciled_dash);
            assert_eq!(ur_st.transcode, 2);
            assert_eq!(ur_st.hw_transcodes, 0);
            assert_eq!(ur_st.sw_transcodes, 0);
            assert_eq!(ur_st.audio_only_transcodes, 0);
            assert_eq!(
                format_transcode_engine_headline(context, &ur_st),
                "0 HW / 0 SW"
            );
            assert!(
                format_transcode_engine_sub_parts(context, &ur_st).is_empty(),
                "unreconciled 0 HW / 0 SW transcodes must not fabricate a 'Software CPU' sub-line"
            );
        });
    }

    #[test]
    fn stop_confirm_closes_when_drawer_closes_or_session_ends() {
        let owner = Owner::new();
        owner.with(|| {
            let stop_confirm = RwSignal::new(true);

            // Active open drawer leaves confirmation open and does not request close-button focus.
            assert!(!sync_stop_confirm_open(true, false, stop_confirm));
            assert!(stop_confirm.get_untracked());

            // Session ends while drawer stays open -> confirmation closes and requests close-button focus (OC5-8).
            assert!(sync_stop_confirm_open(true, true, stop_confirm));
            assert!(!stop_confirm.get_untracked());

            // Already-closed confirmation does not re-trigger focus return.
            assert!(!sync_stop_confirm_open(true, true, stop_confirm));

            // Drawer closes -> confirmation closes without requesting drawer focus.
            stop_confirm.set(true);
            assert!(!sync_stop_confirm_open(false, false, stop_confirm));
            assert!(!stop_confirm.get_untracked());

            // Command guard dismisses open confirmation and blocks dispatch on ended session.
            stop_confirm.set(true);
            assert!(!block_command_if_ended(false, stop_confirm));
            assert!(stop_confirm.get_untracked());
            assert!(block_command_if_ended(true, stop_confirm));
            assert!(!stop_confirm.get_untracked());
        });
    }

    #[test]
    fn drawer_state_preserves_last_seen_live_row_and_marks_ended_when_session_disappears() {
        let snapshot = json!({
            "provider": "jellyfin",
            "sessionId": "s-1",
            "state": "playing",
            "positionSecs": 100,
            "supportsMediaControl": true
        });
        let updated_raw = json!({
            "provider": "jellyfin",
            "sessionId": "s-1",
            "state": "paused",
            "positionSecs": 140,
            "supportsMediaControl": true
        });
        let updated_session = PlaybackSession {
            provider: "jellyfin".into(),
            session_id: "s-1".into(),
            state: "paused".into(),
            position_secs: Some(140.0),
            supports_media_control: true,
            ..Default::default()
        };
        let live_dash = json!({"activeSessions": [updated_raw.clone()]});
        let while_live = resolve_drawer_state(
            &snapshot,
            &live_dash,
            std::slice::from_ref(&updated_session),
            None,
            None,
        );
        assert!(!while_live.is_ended);
        assert_eq!(while_live.raw_row["positionSecs"], 140);
        assert_eq!(while_live.session.state, "paused");

        let cached_raw = ("jellyfin".to_string(), "s-1".to_string(), updated_raw);
        let cached_live = ("jellyfin".to_string(), "s-1".to_string(), updated_session);
        let empty_dash = json!({"activeSessions": []});
        let after_end = resolve_drawer_state(
            &snapshot,
            &empty_dash,
            &[],
            Some(&cached_raw),
            Some(&cached_live),
        );
        assert!(after_end.is_ended);
        assert_eq!(after_end.raw_row["positionSecs"], 140);
        assert_eq!(after_end.session.state, "paused");

        // History rows (no sessionId) are never marked ended.
        let history_row = json!({"id": 42, "provider": "jellyfin", "itemName": "Archive"});
        let history_state = resolve_drawer_state(&history_row, &empty_dash, &[], None, None);
        assert!(!history_state.is_ended);
    }

    #[test]
    fn nc3_1_artwork_branch_does_not_rerun_on_session_position_or_title_polls() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            let servers = Signal::derive(move || {
                vec![ProviderStatus {
                    provider: "jellyfin".into(),
                    server_id: "srv-1".into(),
                    status: "connected".into(),
                    ..Default::default()
                }]
            });
            let session_sig = RwSignal::new(PlaybackSession {
                provider: "jellyfin".into(),
                server_id: "srv-1".into(),
                session_id: "s-art".into(),
                item_name: "Interstellar Horizon".into(),
                has_artwork: true,
                artwork_item_id: "art-1".into(),
                position_secs: Some(120.0),
                progress_pct: Some(10.0),
                ..Default::default()
            });
            let session = Memo::new(move |_| session_sig.get());
            let artwork_url = session_artwork_memo(context, session, servers);
            let artwork_failed = RwSignal::new(false);
            let artwork_state = artwork_branch_state(artwork_url, artwork_failed);

            // OC4-11 / NC4-8: exercise the exact `build_artwork_branch` closure used by LiveSession.
            let branch_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let branch_runs_ref = branch_runs.clone();
            let branch_closure = build_artwork_branch(artwork_state, Some, || None);
            let rendered_branch = Memo::new(move |_| {
                branch_runs_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                branch_closure()
            });

            assert_eq!(
                rendered_branch.get().as_deref(),
                Some("/api/v1/auth/streaming/artwork/art-1?provider=jellyfin&serverId=srv-1")
            );
            assert_eq!(branch_runs.load(std::sync::atomic::Ordering::SeqCst), 1);

            // Simulate 5s poll updating position, progress, buffer, bandwidth, and even item_name
            session_sig.update(|s| {
                s.position_secs = Some(125.0);
                s.progress_pct = Some(10.5);
                s.buffered_secs = Some(90.0);
                s.bandwidth_mbps = "18.4".into();
                s.item_name = "Interstellar Horizon (Extended)".into();
            });
            assert_eq!(
                rendered_branch.get().as_deref(),
                Some("/api/v1/auth/streaming/artwork/art-1?provider=jellyfin&serverId=srv-1")
            );
            assert_eq!(
                branch_runs.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "artwork branch must not remount <img> when only session telemetry changes"
            );

            // Failing artwork switches to fallback branch exactly once
            artwork_failed.set(true);
            assert_eq!(rendered_branch.get(), None);
            assert_eq!(branch_runs.load(std::sync::atomic::Ordering::SeqCst), 2);

            // Reset helper clears failure when artwork_url changes to a new item
            session_sig.update(|s| s.artwork_item_id = "art-2".into());
            reset_artwork_failure_on_url_change(artwork_url, artwork_failed);
            assert!(!artwork_failed.get_untracked());
            assert_eq!(
                rendered_branch.get().as_deref(),
                Some("/api/v1/auth/streaming/artwork/art-2?provider=jellyfin&serverId=srv-1")
            );
            assert_eq!(branch_runs.load(std::sync::atomic::Ordering::SeqCst), 3);
        });
    }

    #[test]
    fn fc3_n5_formatted_metadata_memo_is_stable_when_json_unchanged() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            let row_sig = RwSignal::new(json!({
                "sessionId": "s-1",
                "positionSecs": 425.0,
                "ipAddress": "198.51.100.89",
                "deviceId": "px9-jordan"
            }));
            let active_row = Memo::new(move |_| row_sig.get());
            let metadata = formatted_metadata_memo(context, active_row);

            let renders = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let renders_ref = renders.clone();
            let pre_view = Memo::new(move |_| {
                renders_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                metadata.get()
            });

            let first = pre_view.get();
            assert!(first.contains("\"positionSecs\": 425"));
            assert!(first.contains("\"ipAddress\": \"198.51.100.89\""));
            assert!(first.contains("\"deviceId\": \"px9-jordan\""));
            assert_eq!(renders.load(std::sync::atomic::Ordering::SeqCst), 1);

            // Equivalent integer encoding produces identical cleaned JSON -> no <pre> re-render
            row_sig.set(json!({
                "sessionId": "s-1",
                "positionSecs": 425,
                "ipAddress": "198.51.100.89",
                "deviceId": "px9-jordan"
            }));
            assert_eq!(pre_view.get(), first);
            assert_eq!(renders.load(std::sync::atomic::Ordering::SeqCst), 1);

            // Actual change updates <pre>
            row_sig.set(json!({
                "sessionId": "s-1",
                "positionSecs": 430,
                "ipAddress": "198.51.100.89",
                "deviceId": "px9-jordan"
            }));
            assert!(pre_view.get().contains("\"positionSecs\": 430"));
            assert_eq!(renders.load(std::sync::atomic::Ordering::SeqCst), 2);

            // NC5-5: non-admin viewers never see ipAddress or deviceId in Full playback metadata
            context
                .user
                .set(Some(json!({"id": 2, "username": "viewer", "role": "user"})));
            let redacted = pre_view.get();
            assert!(redacted.contains("\"positionSecs\": 430"));
            assert!(!redacted.contains("ipAddress"));
            assert!(!redacted.contains("198.51.100.89"));
            assert!(!redacted.contains("deviceId"));
            assert!(!redacted.contains("px9-jordan"));

            // OC6-8 / NC6-7: snake_case ip_address / device_id are also stripped for non-admins
            row_sig.set(json!({
                "sessionId": "s-2",
                "positionSecs": 435,
                "ip_address": "198.51.100.90",
                "device_id": "px9-snake"
            }));
            let redacted_snake = pre_view.get();
            assert!(redacted_snake.contains("\"sessionId\": \"s-2\""));
            assert!(redacted_snake.contains("\"positionSecs\": 435"));
            assert!(!redacted_snake.contains("ip_address"));
            assert!(!redacted_snake.contains("198.51.100.90"));
            assert!(!redacted_snake.contains("device_id"));
            assert!(!redacted_snake.contains("px9-snake"));

            // Admins still see snake_case ip_address / device_id when present
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            let admin_snake = pre_view.get();
            assert!(admin_snake.contains("\"ip_address\": \"198.51.100.90\""));
            assert!(admin_snake.contains("\"device_id\": \"px9-snake\""));
        });
    }

    #[test]
    fn fr5_n1_audio_only_sessions_omit_video_and_move_container_to_audio() {
        // Music transcode where container pipeline equals audio codec pipeline -> deduplicated once in AUDIO
        let music = PlaybackSession {
            item_type: "Audio".into(),
            container: "FLAC".into(),
            target_container: "AAC".into(),
            audio_codec: "FLAC".into(),
            target_audio_codec: "AAC".into(),
            audio_layout: "Stereo".into(),
            audio_channels: "2".into(),
            audio_language: "ENG".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&music);
        assert!(!has_video);
        assert!(video_tokens.is_empty());
        assert_eq!(audio_container, None);
        assert_eq!(
            audio_tokens,
            vec![
                ("FLAC → AAC".into(), true),
                ("Stereo (2ch)".into(), true),
                ("ENG".into(), true),
            ]
        );

        // Music fixture (FLAC -> M4A container, FLAC -> AAC audio, no video) has NO VIDEO
        // and carries the container token separately so the AUDIO row prefixes it with "Container" (FR6-N2).
        let music_fixture = PlaybackSession {
            item_type: "Audio".into(),
            container: "FLAC".into(),
            target_container: "M4A".into(),
            audio_codec: "FLAC".into(),
            target_audio_codec: "AAC".into(),
            audio_layout: "Stereo".into(),
            audio_channels: "2".into(),
            audio_language: "ENG".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&music_fixture);
        assert!(!has_video);
        assert!(video_tokens.is_empty());
        assert_eq!(audio_container.as_deref(), Some("FLAC → M4A"));
        assert_eq!(
            audio_tokens,
            vec![
                ("FLAC → AAC".into(), true),
                ("Stereo (2ch)".into(), true),
                ("ENG".into(), true),
            ]
        );

        // Distinct container on audio track -> labeled container token leads AUDIO row
        let m4a_track = PlaybackSession {
            item_type: "track".into(),
            container: "m4a".into(),
            audio_codec: "alac".into(),
            audio_layout: "Stereo".into(),
            audio_channels: "2".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&m4a_track);
        assert!(!has_video);
        assert!(video_tokens.is_empty());
        assert_eq!(audio_container.as_deref(), Some("M4A"));
        assert_eq!(
            audio_tokens,
            vec![("ALAC".into(), true), ("Stereo (2ch)".into(), true)]
        );

        // Unknown/empty item type with no video fields also omits VIDEO and moves container to AUDIO
        let no_video_fields = PlaybackSession {
            container: "ogg".into(),
            audio_codec: "opus".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&no_video_fields);
        assert!(!has_video);
        assert!(video_tokens.is_empty());
        assert_eq!(audio_container.as_deref(), Some("OGG"));
        assert_eq!(audio_tokens, vec![("Opus".into(), true)]);

        // Contract 17 (OC6-1 / FC6-F1 / NC6-1): itemType "Audio" (Jellyfin/Emby MusicVideo)
        // with real video HEVC -> H.264 at 1080p KEEPS VIDEO on card and in drawer.
        let music_video = PlaybackSession {
            item_type: "Audio".into(),
            video_resolution: "1080p".into(),
            video_codec: "hevc".into(),
            target_video_codec: "h264".into(),
            container: "mkv".into(),
            target_container: "mp4".into(),
            audio_codec: "aac".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&music_video);
        assert!(has_video);
        assert_eq!(
            video_tokens,
            vec![
                ("1080p FHD".into(), true),
                ("HEVC → H.264".into(), true),
                ("MKV → MP4".into(), true),
            ]
        );
        assert_eq!(audio_container, None);
        assert_eq!(audio_tokens, vec![("AAC".into(), true)]);
        assert!(row_has_video(&json!({
            "itemType": "Audio",
            "videoResolution": "1080p",
            "videoCodec": "hevc",
            "targetVideoCodec": "h264"
        })));

        // Contract 17: itemType "Audio" with only a cover-art "mjpeg" codec (even with
        // cover-art resolution/fps/range) has NO VIDEO.
        let cover_art_audio = PlaybackSession {
            item_type: "Audio".into(),
            video_codec: "mjpeg".into(),
            video_resolution: "600x600".into(),
            video_framerate: Some(90000.0),
            video_range: "SDR".into(),
            container: "mp3".into(),
            audio_codec: "mp3".into(),
            ..Default::default()
        };
        assert!(!session_has_video(&cover_art_audio));
        assert!(!row_has_video(&json!({
            "itemType": "Audio",
            "videoCodec": "mjpeg",
            "videoResolution": "600x600",
            "videoRange": "SDR"
        })));
        for image_codec in ["mjpeg", "mjpg", "png", "jpeg", "jpg", "bmp", "gif", "webp"] {
            assert!(
                !session_has_video_fields("Audio", image_codec, "", "1080p", Some(24.0)),
                "image codec {image_codec} must not count as video on audio items"
            );
            assert!(
                !session_has_video_fields("", image_codec, "", "", None),
                "image codec {image_codec} must not count as video on unknown item types"
            );
            assert!(
                !session_has_video_fields("", image_codec, "", "600x600", Some(90000.0)),
                "image codec {image_codec} + cover-art dimensions/fps must not count as video on empty item types"
            );
            assert!(
                !session_has_video_fields("unknown", image_codec, "", "600x600", Some(24.0)),
                "image codec {image_codec} + cover-art dimensions/fps must not count as video on unknown item types"
            );
        }

        // Contract 17 (FC7-2 / OC7-5): unknown/empty item types.
        // - resolution only -> video
        assert!(session_has_video_fields("", "", "", "1080p", None));
        assert!(session_has_video_fields("unknown", "", "", "1080p", None));
        assert!(row_has_video(&json!({
            "itemType": "",
            "videoResolution": "1080p"
        })));
        // - fps only -> video
        assert!(session_has_video_fields("", "", "", "", Some(24.0)));
        assert!(session_has_video_fields("unknown", "", "", "", Some(29.97)));
        assert!(row_has_video(&json!({
            "itemType": "",
            "videoFramerate": 24.0
        })));
        // - literal "unknown" with a real codec -> video
        assert!(session_has_video_fields("unknown", "hevc", "", "", None));
        assert!(session_has_video_fields("Unknown", "", "h264", "", None));
        assert!(row_has_video(&json!({
            "itemType": "unknown",
            "videoCodec": "hevc"
        })));
        // - mjpeg + "600x600" -> NO video (cover art on unknown/empty type)
        assert!(!session_has_video_fields("", "mjpeg", "", "600x600", None));
        assert!(!session_has_video_fields(
            "unknown",
            "mjpeg",
            "",
            "600x600",
            Some(90000.0)
        ));
        assert!(!row_has_video(&json!({
            "itemType": "",
            "videoCodec": "mjpeg",
            "videoResolution": "600x600"
        })));
        // - non-image targetVideoCodec still counts as video even on empty type
        assert!(session_has_video_fields(
            "", "mjpeg", "h264", "600x600", None
        ));

        // Contract 17 (OC6-5 / NC6-5): sparse Movie (container "MKV" -> "TS", no codecs/res/fps)
        // KEEPS VIDEO, with container in VIDEO and not AUDIO.
        let sparse_movie = PlaybackSession {
            item_type: "Movie".into(),
            container: "MKV".into(),
            target_container: "TS".into(),
            audio_codec: "aac".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&sparse_movie);
        assert!(has_video);
        assert_eq!(video_tokens, vec![("MKV → TS".into(), true)]);
        assert_eq!(audio_container, None);
        assert_eq!(audio_tokens, vec![("AAC".into(), true)]);
        assert!(row_has_video(&json!({
            "itemType": "Movie",
            "container": "MKV",
            "targetContainer": "TS"
        })));

        // Contract 17 (NC6-2): Plex audio item with videoRange "SDR" only has NO VIDEO,
        // and videoRange alone is never video evidence even when itemType is empty/unknown.
        let plex_audio_sdr = PlaybackSession {
            item_type: "Audio".into(),
            video_range: "SDR".into(),
            audio_codec: "flac".into(),
            ..Default::default()
        };
        assert!(!session_has_video(&plex_audio_sdr));
        assert!(!row_has_video(&json!({
            "itemType": "Audio",
            "videoRange": "SDR",
            "audioCodec": "flac"
        })));
        assert!(!row_has_video(&json!({
            "itemType": "",
            "videoRange": "SDR",
            "audioCodec": "flac"
        })));
        assert!(!row_has_video(&json!({
            "itemType": "podcast",
            "videoRange": "SDR",
            "videoResolution": "600x600",
            "audioCodec": "aac"
        })));

        // Video session keeps VIDEO row with container and leaves Audio without container
        let movie = PlaybackSession {
            item_type: "Movie".into(),
            video_resolution: "1080p".into(),
            video_codec: "hevc".into(),
            container: "mkv".into(),
            audio_codec: "eac3".into(),
            ..Default::default()
        };
        let SessionCardMediaTokens {
            has_video,
            video_tokens,
            audio_container,
            audio_tokens,
        } = session_card_media_tokens(&movie);
        assert!(has_video);
        assert_eq!(
            video_tokens,
            vec![
                ("1080p FHD".into(), true),
                ("HEVC".into(), true),
                ("MKV".into(), true),
            ]
        );
        assert_eq!(audio_container, None);
        assert_eq!(audio_tokens, vec![("E-AC-3".into(), true)]);

        // Drawer omits Video group and prepends containerPipeline to DETAIL_GROUPS's Audio keys (OC6-6)
        let audio_row = json!({
            "itemType": "Audio",
            "container": "FLAC",
            "targetContainer": "AAC",
            "audioCodec": "FLAC",
            "targetAudioCodec": "AAC"
        });
        assert!(!row_has_video(&audio_row));
        let video_default = DETAIL_GROUPS
            .iter()
            .find(|(name, _)| *name == "Video")
            .unwrap()
            .1;
        let audio_default = DETAIL_GROUPS
            .iter()
            .find(|(name, _)| *name == "Audio")
            .unwrap()
            .1;
        assert!(drawer_group_keys("Video", video_default, false).is_empty());
        let mut expected_audio_only = vec!["containerPipeline"];
        expected_audio_only.extend_from_slice(audio_default);
        assert_eq!(
            drawer_group_keys("Audio", audio_default, false),
            expected_audio_only
        );
        assert_eq!(
            drawer_group_keys("Video", video_default, true),
            video_default
        );
        assert_eq!(
            drawer_group_keys("Audio", audio_default, true),
            audio_default
        );

        // FR6-N2: container label reuses the existing "container" catalog key (no new key needed).
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            assert_eq!(detail_label(context, "containerPipeline"), "Container");
        });
    }

    #[test]
    fn library_servers_selects_only_connected_or_demo_providers_with_reported_counts() {
        let counts = LibraryCounts {
            movies: 441,
            series: 178,
            episodes: 6506,
            audio: 0,
            collections: 58,
            extra: Default::default(),
        };
        let servers = vec![
            ProviderStatus {
                provider: "jellyfin".into(),
                name: "Jellyfin".into(),
                status: "connected".into(),
                library_counts: Some(counts.clone()),
                ..Default::default()
            },
            ProviderStatus {
                provider: "plex".into(),
                name: "Plex".into(),
                status: "connected".into(),
                library_counts: None,
                ..Default::default()
            },
            ProviderStatus {
                provider: "emby".into(),
                name: "Emby".into(),
                status: "unconfigured".into(),
                library_counts: Some(counts.clone()),
                ..Default::default()
            },
            ProviderStatus {
                provider: "jellyfin".into(),
                name: "Jellyfin (Demo Mode)".into(),
                status: "demo".into(),
                library_counts: Some(counts),
                ..Default::default()
            },
        ];
        let visible = library_servers(&servers);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].name, "Jellyfin");
        assert_eq!(visible[1].name, "Jellyfin (Demo Mode)");
    }

    #[test]
    fn partition_scheduled_tasks_highlights_running_trickplay_and_library_scan() {
        let tasks = vec![
            ScheduledTask {
                id: "t-trickplay".into(),
                key: "RefreshTrickplayImages".into(),
                provider: "jellyfin".into(),
                name: "Generate Trickplay Images".into(),
                state: "Running".into(),
                current_progress_pct: Some(84.0),
                ..Default::default()
            },
            ScheduledTask {
                id: "t-scan".into(),
                key: "RefreshLibrary".into(),
                provider: "jellyfin".into(),
                name: "Scan Media Library".into(),
                state: "Idle".into(),
                ..Default::default()
            },
            ScheduledTask {
                id: "t-cache".into(),
                key: "CleanCache".into(),
                provider: "jellyfin".into(),
                name: "Clean Cache Directory".into(),
                state: "Idle".into(),
                ..Default::default()
            },
        ];
        assert_eq!(tasks[0].format_progress().as_deref(), Some("84%"));
        assert!(tasks[0].is_running());
        assert!(tasks[0].is_trickplay());
        let (highlighted, rest) = partition_scheduled_tasks(&tasks);
        assert_eq!(highlighted.len(), 2);
        assert_eq!(highlighted[0].id, "t-trickplay");
        assert_eq!(highlighted[1].id, "t-scan");
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "t-cache");
    }
}
