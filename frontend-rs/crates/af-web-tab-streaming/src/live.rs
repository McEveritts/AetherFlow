//! Typed provider cards, active playback, and session inspection and controls.
use super::common::*;
use super::types::*;
use af_models::api_streaming::{
    ScheduledTaskCommandRequest, ScheduledTaskCommandResponse, SessionCommandRequest,
    SessionCommandResponse, StreamingDemoRequest, StreamingDemoResponse,
};
use af_web_core::api::{api_url, json_body, percent_encode_header_component, ApiClient};
use af_web_shared::l10n::{
    fmt_label, fmt_time, fmt_time_smart, tt, tt_with, ConfirmDialog, Drawer, Modal,
};
use af_web_shared::state::app;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

mod details;
mod library;
mod session;
pub(super) use details::*;
pub(super) use library::*;
pub(super) use session::*;

/// The configured server a live session plays from. Sessions carry no server ID; the server has
/// one connection per provider, so the provider identifies it unless two share the name.
pub(super) fn session_server<'a>(
    session: &PlaybackSession,
    servers: &'a [ProviderStatus],
) -> Option<&'a ProviderStatus> {
    let mut matching = servers.iter().filter(|server| {
        server
            .provider
            .trim()
            .eq_ignore_ascii_case(session.provider.trim())
    });
    let server = matching.next()?;
    (matching.next().is_none() && !server.server_id.trim().is_empty()).then_some(server)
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
    let server = session_server(session, servers)?;
    let encoded_item = percent_encode_header_component(item_id);
    let encoded_provider = percent_encode_header_component(&provider);
    let encoded_server = percent_encode_header_component(server.server_id.trim());
    Some(api_url(&format!(
        "/api/v1/auth/streaming/artwork/{encoded_item}?provider={encoded_provider}&serverId={encoded_server}"
    )))
}

/// Whether a live Jellyfin, Emby or Plex server is connected. Provider and
/// status compare case-insensitively (r5 R2.2), like the Library list's
/// `is_connected_status`, so a "Connected" server also hides the demo seed
/// controls and blocks seeding.
pub(super) fn has_connected_live_provider(servers: &[ProviderStatus]) -> bool {
    servers.iter().any(|server| {
        matches!(
            server.provider.trim().to_ascii_lowercase().as_str(),
            "jellyfin" | "emby" | "plex"
        ) && is_connected_status(&server.status)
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
    if !series.is_empty() {
        parts.push(series.to_string());
    }
    let (season, episode) = (session.season_number, session.episode_number);
    let has_season = season != 0;
    let has_episode = episode != 0;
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

/// Builds the client + device origin tokens for the v2 session card viewer row
/// (the server name is displayed separately in the card footer).
pub(super) fn session_client_device_tokens(session: &PlaybackSession) -> Vec<String> {
    let client_ver = match (session.client_name.trim(), session.app_version.trim()) {
        ("", "") => String::new(),
        (c, "") => c.to_string(),
        ("", v) => v.to_string(),
        (c, v) => format!("{c} {v}"),
    };
    [client_ver, session.device_name.trim().to_string()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect()
}

fn is_grapheme_extend(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}' // Combining Diacritical Marks
        | '\u{0483}'..='\u{0489}' // Cyrillic combining marks
        | '\u{0591}'..='\u{05BD}' // Hebrew combining marks
        | '\u{05BF}' | '\u{05C1}'..='\u{05C2}' | '\u{05C4}'..='\u{05C5}' | '\u{05C7}'
        | '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}'
        | '\u{0901}'..='\u{0903}' | '\u{093C}' | '\u{093E}'..='\u{094F}'
        | '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}'
        | '\u{1AB0}'..='\u{1AFF}' // Combining Diacritical Marks Extended
        | '\u{1DC0}'..='\u{1DFF}' // Combining Diacritical Marks Supplement
        | '\u{20D0}'..='\u{20FF}' // Combining Diacritical Marks for Symbols
        | '\u{3099}'..='\u{309A}' // Kana voiced sound marks
        | '\u{FE00}'..='\u{FE0F}' // Variation Selectors
        | '\u{FE20}'..='\u{FE2F}' // Combining Half Marks
        | '\u{1F3FB}'..='\u{1F3FF}' // Emoji Fitzpatrick modifiers
        | '\u{E0100}'..='\u{E01EF}' // Variation Selectors Supplement
    )
}

fn first_grapheme(s: &str) -> Option<&str> {
    let mut iter = s.char_indices().peekable();
    let (start, first) = iter.next()?;
    let mut end = start + first.len_utf8();
    if matches!(first, '\u{1F1E6}'..='\u{1F1FF}') {
        if let Some(&(idx, next)) = iter.peek() {
            if matches!(next, '\u{1F1E6}'..='\u{1F1FF}') {
                end = idx + next.len_utf8();
                iter.next();
            }
        }
    }
    while let Some(&(idx, ch)) = iter.peek() {
        if is_grapheme_extend(ch) {
            end = idx + ch.len_utf8();
            iter.next();
        } else if ch == '\u{200D}' {
            end = idx + ch.len_utf8();
            iter.next();
            if let Some((j_idx, joined)) = iter.next() {
                end = j_idx + joined.len_utf8();
            }
        } else {
            break;
        }
    }
    Some(&s[start..end])
}

/// Returns the neutral initial grapheme for a viewer avatar.
/// Takes the first grapheme (starting at the first alphanumeric character when
/// present), keeps the original base character if uppercasing expands to
/// multiple characters (e.g. `"ß"` stays `"ß"`), and returns `"?"` for
/// empty or whitespace-only names.
pub(crate) fn avatar_initial(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "?".to_string();
    }
    let start_idx = trimmed
        .char_indices()
        .find(|(_, ch)| ch.is_alphanumeric())
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    let Some(cluster) = first_grapheme(&trimmed[start_idx..]) else {
        return "?".to_string();
    };
    let mut chars = cluster.chars();
    let Some(base) = chars.next() else {
        return "?".to_string();
    };
    let rest = chars.as_str();
    let mut upper = base.to_uppercase();
    let single_upper = match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => base,
    };
    let mut out = String::with_capacity(cluster.len());
    out.push(single_upper);
    out.push_str(rest);
    out
}

/// Maps a normalized play-method token to its UI v2 semantic tone.
/// Direct play = ok (green), Direct stream = accent (indigo), Transcode = warn (amber).
pub(crate) fn play_method_tone(method_token: &str) -> Option<&'static str> {
    match method_token {
        "direct-play" => Some("ok"),
        "direct-stream" => Some("accent"),
        "transcode" => Some("warn"),
        _ => None,
    }
}

/// Maps `provider_status_tone` (types.rs: `"success"`, `"warning"`, `"danger"`,
/// `"muted"`) onto UI v2 `data-tone` values (`"ok"`, `"warn"`, `"bad"`, `"muted"`).
pub(super) fn provider_status_v2_tone(status_tone: &str) -> &'static str {
    match status_tone {
        "success" => "ok",
        "warning" => "warn",
        "danger" => "bad",
        _ => "muted",
    }
}

/// Stable row key for a provider row in keyed `<For>` lists (A2.2).
pub(super) fn provider_row_key(server: &ProviderStatus) -> String {
    let sid = server.server_id.trim();
    if !sid.is_empty() {
        format!("{}:{}", server.provider.trim().to_ascii_lowercase(), sid)
    } else {
        format!(
            "{}:{}",
            server.provider.trim().to_ascii_lowercase(),
            server.name.trim().to_ascii_lowercase()
        )
    }
}

/// Resolves the UI v2 callout tone for a provider connection issue banner from
/// its status string: warning-only states (`degraded`, `unconfigured`) stay
/// `"warn"`, while broken/disconnected/error providers use `"bad"` (A2.2 / B2.7).
pub(super) fn provider_issue_callout_tone_for_status(status: &str) -> &'static str {
    match provider_status_tone(status) {
        "warning" => "warn",
        _ => "bad",
    }
}

/// Builds a concise screen-reader summary of active provider connection issues
/// for the always-mounted `role="status"` live region (A2.2).
pub(super) fn provider_issue_status_summary(
    context: af_web_shared::state::AppContext,
    issues: &[ProviderStatus],
) -> String {
    issues
        .iter()
        .filter_map(|server| {
            let issue_key = provider_connection_issue(&server.status, &server.error_message)?;
            let name = if server.name.trim().is_empty() {
                fmt_label(&server.provider)
            } else {
                server.name.clone()
            };
            Some(format!("{name}: {}", tt(context, issue_key)))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Formats a megabits-per-second throughput value using the shared locale
/// decimal formatter and localized `"Mbps"` catalog unit (A2.1).
pub(super) fn format_live_mbps(context: af_web_shared::state::AppContext, mbps: f64) -> String {
    let loc = af_web_shared::l10n::locale(context);
    format!(
        "{} {}",
        format_locale_decimal(mbps, 1, &loc),
        tt(context, "Mbps")
    )
}

/// Formats a bits-per-second bitrate with locale decimals and a localized
/// unit: `"Mbps"` (one decimal) from 1 Mbps up, `"kbps"` (whole numbers)
/// below that (A2.1, r4 A2.1). A sub-megabit rate that would round to
/// "1000 kbps" is shown as megabits instead.
pub(super) fn format_live_bitrate(
    context: af_web_shared::state::AppContext,
    bits_per_second: f64,
) -> String {
    if !bits_per_second.is_finite() || bits_per_second < 0.0 {
        return String::new();
    }
    let kbps = (bits_per_second / 1_000.0).round();
    if kbps >= 1_000.0 {
        format_live_mbps(context, bits_per_second / 1_000_000.0)
    } else {
        let loc = af_web_shared::l10n::locale(context);
        format!(
            "{} {}",
            format_locale_decimal(kbps, 0, &loc),
            tt(context, "kbps")
        )
    }
}

/// Formats a framerate value with locale decimals and the localized `"fps"`
/// catalog unit (A2.1).
pub(super) fn format_live_fps(
    context: af_web_shared::state::AppContext,
    fps: f64,
    decimals: usize,
) -> String {
    let loc = af_web_shared::l10n::locale(context);
    format!(
        "{} {}",
        format_locale_decimal(fps, decimals, &loc),
        tt(context, "fps")
    )
}

/// Resolves the UI v2 callout tone for session conversion/transcode notes (D9 / B2.2):
/// amber (`"warn"`) only when the play method is Transcode; indigo (`"accent"`) for
/// Direct stream remux/conversion notes and other non-transcode conversion notes.
pub(super) fn session_conversion_callout_tone(play_method: &str) -> &'static str {
    if is_transcode_method(play_method) {
        "warn"
    } else {
        "accent"
    }
}

/// Splits a localized identity string around the parenthesised server ID
/// (supporting both ASCII `(...)` and full-width `（...）`) so the ID can sit in
/// a `white-space: nowrap` span without breaking mid-identifier on narrow screens (B2.5).
pub(super) fn split_parenthesised_server_id<'a>(
    text: &'a str,
    id: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
    if id.is_empty() {
        return None;
    }
    for (open, close) in [('(', ')'), ('（', '）')] {
        let needle = format!("{open}{id}{close}");
        if let Some(start) = text.find(&needle) {
            let end = start + needle.len();
            return Some((&text[..start], &text[start..end], &text[end..]));
        }
    }
    None
}

/// Formats the play-method chip text on session cards and the details drawer:
/// appends localized `· HW` or `· SW` only for video hardware/software
/// transcodes, never for audio-only transcodes, non-transcode streams, or
/// historical rows (`!is_live`) whose `hwAccel` is empty or `"unknown"`.
pub(super) fn session_method_chip_label(
    context: af_web_shared::state::AppContext,
    play_method: &str,
    hw_accel: &str,
    is_video_direct: Option<bool>,
    is_live: bool,
) -> String {
    let base = play_method_label(context, play_method);
    if base.is_empty() || !is_transcode_method(play_method) {
        return base;
    }
    let trimmed_hw = hw_accel.trim();
    if !is_live && (trimmed_hw.is_empty() || trimmed_hw.eq_ignore_ascii_case("unknown")) {
        return base;
    }
    match hw_accel_display(play_method, trimmed_hw, is_video_direct) {
        HwDisplay::Hardware(_) => format!("{base} · {}", tt(context, "HW")),
        HwDisplay::Software => format!("{base} · {}", tt(context, "SW")),
        HwDisplay::AudioOnly | HwDisplay::None => base,
    }
}

/// A piece of a stat headline: a number, a quieter unit or word, or a faint
/// `"·"` separator between two counts (r5 R2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatSegment {
    Value,
    Unit,
    Sep,
}

/// Splits a localized stat headline like `"63.0 Mbps"`, `"312h 26m"`,
/// `"2.5 TiB"`, `"2 LAN · 1 WAN"`, or `"1 HW · 1 SW"` into segments so numbers
/// stay prominent, units and words render in the quieter `.af-v2-stat-unit`
/// style, and a `"·"` between counts renders as a faint `.af-v2-sep`, without
/// altering `textContent` or catalog translations.
pub(crate) fn split_stat_value_segments(text: &str) -> Vec<(String, StatSegment)> {
    if !text.chars().any(|c| c.is_ascii_digit()) {
        return vec![(text.to_string(), StatSegment::Value)];
    }
    let mut runs: Vec<(String, bool)> = Vec::new();
    let mut buf = String::new();
    let mut in_num = false;
    let chars: Vec<char> = text.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let is_num_char = ch.is_ascii_digit()
            || ((ch == '.' || ch == ',' || ch == '\u{202f}')
                && in_num
                && chars.get(idx + 1).is_some_and(char::is_ascii_digit));
        if idx == 0 {
            in_num = is_num_char;
            buf.push(ch);
        } else if is_num_char == in_num {
            buf.push(ch);
        } else {
            runs.push((std::mem::take(&mut buf), in_num));
            in_num = is_num_char;
            buf.push(ch);
        }
    }
    if !buf.is_empty() {
        runs.push((buf, in_num));
    }
    let mut out = Vec::with_capacity(runs.len());
    for (run, is_num) in runs {
        if is_num {
            out.push((run, StatSegment::Value));
            continue;
        }
        let mut pieces = run.split('·').peekable();
        while let Some(piece) = pieces.next() {
            if !piece.is_empty() {
                out.push((piece.to_string(), StatSegment::Unit));
            }
            if pieces.peek().is_some() {
                out.push(("·".to_string(), StatSegment::Sep));
            }
        }
    }
    out
}

/// Renders a localized stat headline with prominent numbers, quieter unit
/// labels and faint separators while keeping byte-identical `textContent`
/// across all locales.
pub(crate) fn render_stat_segments(value: &str) -> AnyView {
    split_stat_value_segments(value)
        .into_iter()
        .map(|(seg, kind)| match kind {
            StatSegment::Value => view! { <span>{seg}</span> }.into_any(),
            // r7 R3.3 (B3 request): the space before a unit goes into a zero-width
            // `.af-st-unit-gap` span so B3's unit margin alone sets one gap on every KPI value;
            // textContent stays byte-identical. A whitespace-only unit (after a "·") is unchanged.
            StatSegment::Unit => {
                let unit_start = seg.len() - seg.trim_start().len();
                if unit_start == seg.len() {
                    view! { <span class="af-v2-stat-unit">{seg}</span> }.into_any()
                } else {
                    let lead = seg[..unit_start].to_string();
                    let unit = seg[unit_start..].to_string();
                    view! {
                        {(!lead.is_empty())
                            .then(|| view! { <span class="af-st-unit-gap">{lead}</span> })}
                        <span class="af-v2-stat-unit">{unit}</span>
                    }
                    .into_any()
                }
            }
            StatSegment::Sep => view! {
                <span class="af-v2-sep af-st-stat-sep" aria-hidden="true">{seg}</span>
            }
            .into_any(),
        })
        .collect_view()
        .into_any()
}

/// Splits a codec or container pipeline string containing `" → "` into its left
/// and right halves so the arrow glyph can take the subtle amber accent color
/// while preserving exact `textContent`.
pub(super) fn split_pipeline_arrow(text: &str) -> Option<(&str, &str)> {
    text.split_once(" → ")
}

/// Renders a codec or container pipeline string with a subtly accented arrow
/// while keeping exact `textContent` (e.g. `"HEVC → H.264"`).
pub(super) fn render_pipeline_text(value: String) -> AnyView {
    if let Some((left, right)) = split_pipeline_arrow(&value) {
        let left = format!("{left} ");
        let right = format!(" {right}");
        view! {
            {left}
            <span class="af-st-arrow">{"→"}</span>
            {right}
        }
        .into_any()
    } else {
        view! { {value} }.into_any()
    }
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
pub(super) fn buffered_ahead_secs(
    play_method: &str,
    position_secs: f64,
    duration_secs: f64,
    buffered_secs: Option<f64>,
    transcode_progress_pct: f64,
) -> Option<f64> {
    if !supports_server_buffer_method(play_method) {
        return None;
    }
    let playhead = (duration_secs > 0.0).then(|| position_secs.clamp(0.0, duration_secs));
    let remaining = playhead.map(|playhead| duration_secs - playhead);
    if let Some(secs) = buffered_secs.filter(|secs| *secs >= 0.0) {
        return Some(remaining.map_or(secs, |remaining| secs.min(remaining)));
    }
    // Older peers send transcodeProgressPct without bufferedSecs.
    if transcode_progress_pct <= 0.0 {
        return None;
    }
    let encoded_until = transcode_progress_pct.min(100.0) / 100.0 * duration_secs;
    Some((encoded_until - playhead?).clamp(0.0, remaining?))
}

pub(super) fn effective_buffered_secs(session: &PlaybackSession) -> Option<f64> {
    buffered_ahead_secs(
        &session.play_method,
        session.position_secs as f64,
        session.duration_secs as f64,
        session.buffered_secs.map(|secs| secs as f64),
        session.transcode_progress_pct,
    )
}

/// Minimum visible buffer segment width (in 0..100 SVG units, >= ~6px even on mobile)
/// so short active buffers remain legible.
const MIN_BUFFER_SEGMENT_PCT: f64 = 2.0;

/// Returns `(playhead_pct, Option<(buffer_start_pct, buffer_width_pct)>)`.
pub(super) fn session_buffer_geometry(session: &PlaybackSession) -> (f64, Option<(f64, f64)>) {
    let playhead = session.progress_pct.clamp(0.0, 100.0);
    let buffer_seg = effective_buffered_secs(session).and_then(|ahead| {
        if ahead <= 0.0 || session.duration_secs <= 0 {
            return None;
        }
        let max_width = (100.0 - playhead).max(0.0);
        if max_width <= 0.0 {
            return None;
        }
        let raw_width = (ahead / session.duration_secs as f64) * 100.0;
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
        Some(session.is_video_direct),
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
/// details drawer (FS5 / A2.1): integer when >=10 fps, one decimal below 10 fps.
pub(super) fn format_transcode_fps(
    context: af_web_shared::state::AppContext,
    fps: f64,
) -> Option<String> {
    if !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    let tenths = (fps * 10.0).round();
    if tenths <= 0.0 {
        return None;
    }
    if tenths >= 100.0 {
        Some(format_live_fps(context, fps.round(), 0))
    } else {
        Some(format_live_fps(context, tenths / 10.0, 1))
    }
}

/// Returns `(tooltip_key, display)` for the card meta row, filtering negative or
/// rounds-to-zero values, preferring multiplier speed over FPS, and ignoring
/// `transcodeFps` on Plex where older peers reported speed in that field (OR6/F12/FS5).
pub(super) fn format_transcode_speed(
    context: af_web_shared::state::AppContext,
    session: &PlaybackSession,
) -> Option<(&'static str, TranscodeRateDisplay)> {
    session
        .transcode_speed
        .filter(|v| v.is_finite() && (*v * 10.0).round() > 0.0)
        .map(|spd| {
            let loc = af_web_shared::l10n::locale(context);
            (
                "Transcode speed",
                TranscodeRateDisplay::Multiplier(format!(
                    "{}×",
                    format_locale_decimal(spd, 1, &loc)
                )),
            )
        })
        .or_else(|| {
            if session.provider.trim().eq_ignore_ascii_case("plex") {
                return None;
            }
            format_transcode_fps(context, session.transcode_fps)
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

/// What the details drawer shows: a session that may still be playing, or a stored record.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DrawerSubject {
    Live(Box<PlaybackSession>),
    /// A history row as the grid holds it, with the dashboard's sampled fields merged in.
    Record(Value),
}

impl Default for DrawerSubject {
    fn default() -> Self {
        Self::Record(Value::Null)
    }
}

pub(super) fn is_same_session(a: &PlaybackSession, b: &PlaybackSession) -> bool {
    a.session_id == b.session_id && a.provider == b.provider
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ResolvedDrawerSession {
    /// The row the drawer reads its facts from, under the names of the API's keys.
    pub row: Value,
    pub session: PlaybackSession,
    pub is_ended: bool,
}

/// Resolves the row, session and ended flag for an open details drawer
/// (NR4/FC2/OR15/NC3-5). When a live session disappears from `active_sessions`, keeps
/// the last-seen live state instead of reverting to the click-time snapshot, and marks
/// `is_ended = true` so controls disable.
pub(super) fn resolve_drawer_state(
    subject: &DrawerSubject,
    dashboard: Option<&Dashboard>,
    last_seen: Option<&PlaybackSession>,
) -> ResolvedDrawerSession {
    let opened = match subject {
        DrawerSubject::Live(session) => session.as_ref(),
        DrawerSubject::Record(row) => {
            return ResolvedDrawerSession {
                row: row.clone(),
                session: PlaybackSession::default(),
                is_ended: false,
            }
        }
    };
    let live = dashboard.and_then(|dashboard| {
        dashboard
            .active_sessions
            .iter()
            .find(|session| is_same_session(session, opened))
    });
    let session = live
        .or_else(|| last_seen.filter(|session| is_same_session(session, opened)))
        .unwrap_or(opened);
    ResolvedDrawerSession {
        row: json!(session),
        session: session.clone(),
        is_ended: live.is_none() && dashboard.is_some(),
    }
}

/// Returns the stream rate for the card meta row in a consistent slot even when paused.
pub(super) fn session_card_rate(
    context: af_web_shared::state::AppContext,
    session: &PlaybackSession,
) -> Option<String> {
    if session.bandwidth_mbps > 0.0 {
        Some(format_live_mbps(context, session.bandwidth_mbps))
    } else if session.bitrate_bps > 0 {
        Some(format_live_bitrate(context, session.bitrate_bps as f64))
    } else {
        None
    }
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
    "af-sessions-grid af-st-sessions empty:hidden"
}

fn session_state_label(
    context: af_web_shared::state::AppContext,
    state: &str,
) -> (&'static str, String) {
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
    pub total_bandwidth_mbps: f64,
    pub active_session_bytes: i64,
    pub lan_streams: i64,
    pub wan_streams: i64,
    pub hw_transcodes: i64,
    pub sw_transcodes: i64,
    pub audio_only_transcodes: i64,
    pub hw_engines: Vec<String>,
    pub hw_named_count: i64,
    pub hw_generic_count: i64,
}

pub(super) fn compute_live_summary_stats(dashboard: &Dashboard) -> LiveSummaryStats {
    let sessions = &dashboard.active_sessions;
    let s = &dashboard.live_summary;

    let mut playing_count = 0usize;
    let mut paused_count = 0usize;
    let mut buffering_count = 0usize;
    let mut tc_fallback = 0i64;
    let mut hw_fallback = 0i64;
    let mut sw_fallback = 0i64;
    let mut audio_only_transcodes = 0i64;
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
        if !is_transcode_method(&sess.play_method) {
            continue;
        }
        tc_fallback += 1;
        match hw_accel_display(
            &sess.play_method,
            &sess.hw_accel,
            Some(sess.is_video_direct),
        ) {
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
            HwDisplay::Software => sw_fallback += 1,
            HwDisplay::AudioOnly => audio_only_transcodes += 1,
            HwDisplay::None => {}
        }
    }

    let transcode = i64::from(s.transcode_count);

    // NC4-6 + NC5-4: prefer frontend fallback counts when an older peer omits counts,
    // over-counts audio-only transcodes inside hw/sw (hw + sw + audio_only > transcode),
    // or under-counts hw/sw while the visible sessions account for all transcodes.
    let (hw_transcodes, sw_transcodes) = match (s.hw_transcode_count, s.sw_transcode_count) {
        (Some(hw), Some(sw)) => {
            let srv_hw = i64::from(hw.max(0));
            let srv_sw = i64::from(sw.max(0));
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

    LiveSummaryStats {
        active_count: sessions.len(),
        playing_count,
        paused_count,
        buffering_count,
        direct_play: i64::from(s.direct_play_count),
        direct_stream: i64::from(s.direct_stream_count),
        transcode,
        total_bandwidth_mbps: s.total_bandwidth_mbps,
        active_session_bytes: s.active_session_bytes,
        lan_streams: i64::from(s.lan_streams),
        wan_streams: i64::from(s.wan_streams),
        hw_transcodes,
        sw_transcodes,
        audio_only_transcodes,
        hw_engines,
        hw_named_count,
        hw_generic_count,
    }
}

/// Formats the headline for the Transcode engine summary tile (FR5-N4):
/// `"None"` when no transcodes are active, otherwise `"{hw} HW · {sw} SW"`
/// (including `"0 HW · 0 SW"` when all transcodes are audio-only, paired with `"N audio-only"`).
pub(super) fn format_transcode_engine_headline(
    context: af_web_shared::state::AppContext,
    st: &LiveSummaryStats,
) -> String {
    if st.transcode == 0 {
        tt(context, "None")
    } else {
        let loc = af_web_shared::l10n::locale(context);
        let hw = format_library_count(st.hw_transcodes.max(0) as u64, &loc);
        let sw = format_library_count(st.sw_transcodes.max(0) as u64, &loc);
        tt_with(context, "{hw} HW · {sw} SW", &[("hw", &hw), ("sw", &sw)])
    }
}

/// Formats the reconciled sub-line tokens for the Transcode engine summary tile
/// (FR4-N2 / FR4C-N5 / NC4-6 / NC5-4), e.g. `["NVENC + 1 other HW", "1 Software CPU", "1 audio-only"]`.
pub(super) fn format_transcode_engine_sub_parts(
    context: af_web_shared::state::AppContext,
    st: &LiveSummaryStats,
) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    if st.transcode == 0 {
        parts.push(tt(context, "No active transcodes"));
        return parts;
    }
    let loc = af_web_shared::l10n::locale(context);
    if st.hw_transcodes > 0 && !st.hw_engines.is_empty() {
        let named = st.hw_engines.join(", ");
        let other_hw = st
            .hw_generic_count
            .max(st.hw_transcodes.saturating_sub(st.hw_named_count));
        if other_hw > 0 {
            let count = format_library_count(other_hw.max(0) as u64, &loc);
            parts.push(tt_with(
                context,
                "{engines} + {count} other HW",
                &[("engines", &named), ("count", &count)],
            ));
        } else {
            parts.push(named);
        }
    } else if st.hw_transcodes > 0 {
        let count = format_library_count(st.hw_transcodes.max(0) as u64, &loc);
        parts.push(tt_with(context, "{count} HW", &[("count", &count)]));
    }
    if st.sw_transcodes > 0 {
        let count = format_library_count(st.sw_transcodes.max(0) as u64, &loc);
        parts.push(tt_with(
            context,
            "{count} Software CPU",
            &[("count", &count)],
        ));
    }
    if st.audio_only_transcodes > 0 {
        let count = format_library_count(st.audio_only_transcodes.max(0) as u64, &loc);
        parts.push(tt_with(context, "{count} audio-only", &[("count", &count)]));
    }
    parts
}

/// Memoizes the resolved artwork URL for a live session so position/progress polls
/// do not invalidate artwork state (OR12 / NC3-1).
pub(super) fn session_artwork_memo(
    context: af_web_shared::state::AppContext,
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
    context: af_web_shared::state::AppContext,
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
        Some(session.video_framerate),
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
    /// Container pipeline for video cards, shown in the Transfer fact
    /// ("17.2 GiB · MKV → MP4", r4 B2.3) instead of the Video fact.
    pub transfer_container: Option<String>,
}

/// Builds the video/audio fact tokens for a live session card (FR5-N1 / OC5-1 / FC5-F2 / FR6-N2 / B2.4).
/// When `!has_video`, `video_tokens` is empty and any container pipeline moves to
/// `audio_container` (deduplicated when identical to the audio codec pipeline, e.g. `FLAC → AAC`),
/// rendered in its own Container fact cell on audio-only cards. Video cards carry the container
/// pipeline in `transfer_container`, rendered after the transfer size (r4 B2.3), so it is never a
/// Video token.
pub(super) fn session_card_media_tokens(
    context: af_web_shared::state::AppContext,
    s: &PlaybackSession,
) -> SessionCardMediaTokens {
    let has_video = session_has_video(s);
    let container_pipe = format_container_pipeline(&s.container, &s.target_container);
    let video_tokens: Vec<(String, bool)> = if has_video {
        let video_codec = format_codec_pipeline(
            &s.video_codec,
            &s.target_video_codec,
            Some(s.is_video_direct),
        );
        let fps_str = if s.video_framerate > 0.0 {
            format_live_fps(context, s.video_framerate, 2)
        } else {
            String::new()
        };
        let video_res = resolution_label(&s.video_resolution);
        [
            (video_res, true),
            (s.video_range.trim().to_string(), false),
            (video_codec, true),
            (fps_str, true),
        ]
        .into_iter()
        .filter(|(p, _)| !p.is_empty())
        .collect()
    } else {
        Vec::new()
    };

    let audio_codec = format_codec_pipeline(
        &s.audio_codec,
        &s.target_audio_codec,
        Some(s.is_audio_direct),
    );
    let audio_layout = format_audio_layout(&s.audio_layout, &s.audio_channels.to_string());
    let audio_container = (!has_video
        && !container_pipe.is_empty()
        && !container_pipe.eq_ignore_ascii_case(&audio_codec))
    .then_some(container_pipe.clone());
    let transfer_container = (has_video && !container_pipe.is_empty()).then_some(container_pipe);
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
        transfer_container,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_models::api_streaming::history::HistoryItem;

    #[test]
    fn scoped_artwork_url_uses_the_unambiguous_server_and_rejects_ambiguous_or_unsafe() {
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
        // Two servers for the same provider -> ambiguous.
        assert_eq!(session_artwork_url(&session, &ambiguous_servers), None);

        // No matching server, or one without an ID, cannot be inferred.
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

    fn live_session(id: &str) -> PlaybackSession {
        PlaybackSession {
            session_id: id.into(),
            provider: "jellyfin".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_live_session_belongs_to_the_only_server_of_its_provider() {
        let server = |provider: &str, id: &str| ProviderStatus {
            provider: provider.into(),
            server_id: id.into(),
            ..Default::default()
        };
        let session = live_session("s-1");
        let servers = [server("plex", "plex-1"), server("Jellyfin", "jf-1")];
        assert_eq!(
            session_server(&session, &servers).map(|server| server.server_id.as_str()),
            Some("jf-1")
        );
        let two = [server("jellyfin", "jf-1"), server("jellyfin", "jf-2")];
        assert_eq!(session_server(&session, &two), None);
        assert_eq!(session_server(&session, &[server("jellyfin", " ")]), None);
    }

    #[test]
    fn drawer_follows_the_poll_and_keeps_the_last_state_of_an_ended_session() {
        let at = |position_secs| PlaybackSession {
            position_secs,
            ..live_session("s-1")
        };
        let subject = DrawerSubject::Live(Box::new(at(10)));
        let playing = Dashboard {
            active_sessions: vec![live_session("s-2"), at(20)],
            ..Default::default()
        };
        let live = resolve_drawer_state(&subject, Some(&playing), None);
        assert!(!live.is_ended);
        assert_eq!(live.session, at(20));
        assert_eq!(live.row["positionSecs"], 20);

        let ended = resolve_drawer_state(&subject, Some(&Dashboard::default()), Some(&at(20)));
        assert!(ended.is_ended);
        assert_eq!(ended.row["positionSecs"], 20);

        // Without a dashboard nothing says the session ended.
        let unknown = resolve_drawer_state(&subject, None, Some(&live_session("s-2")));
        assert!(!unknown.is_ended);
        assert_eq!(unknown.session, at(10));

        let record = json!({ "id": 7, "itemName": "Pilot" });
        let stored = resolve_drawer_state(
            &DrawerSubject::Record(record.clone()),
            Some(&Dashboard::default()),
            None,
        );
        assert!(!stored.is_ended);
        assert_eq!(stored.row, record);
    }

    /// The drawer looks its facts up by JSON key, so the compiler cannot see a renamed field.
    #[test]
    fn every_drawer_key_is_a_field_the_api_sends() {
        // Fields the API leaves out while they are empty.
        let session = json!(PlaybackSession {
            series_name: "Show".into(),
            season_number: 1,
            episode_number: 2,
            target_container: "ts".into(),
            target_video_codec: "h264".into(),
            video_framerate: 24.0,
            target_audio_codec: "aac".into(),
            audio_language: "eng".into(),
            subtitle_codec: "srt".into(),
            subtitle_language: "eng".into(),
            hw_accel: "vaapi".into(),
            transcode_progress_pct: 50.0,
            transcode_fps: 60.0,
            transcode_speed: Some(2.0),
            transcode_throttled: Some(false),
            buffered_secs: Some(30),
            ..Default::default()
        });
        let record = json!(HistoryItem {
            device_id: Some("d1".into()),
            ip_address: Some("192.0.2.10".into()),
            ..Default::default()
        });
        let sources = |key: &'static str| -> Vec<&'static str> {
            match key {
                "videoCodecPipeline" => vec!["videoCodec", "targetVideoCodec", "isVideoDirect"],
                "audioCodecPipeline" => vec!["audioCodec", "targetAudioCodec", "isAudioDirect"],
                "containerPipeline" => vec!["container", "targetContainer"],
                "audioLayout" => vec!["audioLayout", "audioChannels"],
                "subtitleDelivery" => vec!["transcodeReasons"],
                key if is_composite_detail_key(key) => composite_part_keys(key).to_vec(),
                key => vec![key],
            }
        };
        for key in DETAIL_GROUPS.iter().flat_map(|(_, keys)| *keys) {
            for source in sources(key) {
                assert!(session.get(source).is_some(), "live session: {source}");
            }
        }
        for key in ["sessionId", "itemName", "itemType", "startedAtObserved"] {
            assert!(session.get(key).is_some(), "live session: {key}");
        }
        for key in HISTORY_RECORD_GROUP.1 {
            assert!(record.get(*key).is_some(), "history record: {key}");
        }
        for key in DRAWER_METADATA_KEYS {
            assert!(
                session.get(key).is_some() || record.get(key).is_some(),
                "metadata: {key}"
            );
        }
    }

    #[test]
    fn live_summary_counts_sessions_when_an_older_server_omits_the_hardware_split() {
        let transcode = |hw_accel: &str, is_video_direct| PlaybackSession {
            play_method: "Transcode".into(),
            state: "playing".into(),
            hw_accel: hw_accel.into(),
            is_video_direct,
            ..Default::default()
        };
        let mut dashboard = Dashboard {
            active_sessions: vec![
                transcode("vaapi", false),
                transcode("", false),
                transcode("", true),
            ],
            ..Default::default()
        };
        dashboard.live_summary.transcode_count = 3;
        dashboard.live_summary.total_bandwidth_mbps = 12.5;
        let stats = compute_live_summary_stats(&dashboard);
        assert_eq!((stats.hw_transcodes, stats.sw_transcodes), (1, 1));
        assert_eq!(stats.audio_only_transcodes, 1);
        assert_eq!(stats.transcode, 3);
        assert_eq!(stats.playing_count, 3);
        assert_eq!(stats.total_bandwidth_mbps, 12.5);
    }

    #[test]
    fn fc3_n5_formatted_metadata_memo_is_stable_when_json_unchanged() {
        let owner = Owner::new();
        owner.with(|| {
            let context = af_web_shared::state::AppContext::new();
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
}
