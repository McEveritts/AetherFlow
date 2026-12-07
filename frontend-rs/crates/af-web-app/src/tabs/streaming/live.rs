//! Typed provider cards, active playback, and session inspection and controls.
use super::common::*;
use super::types::*;
use crate::state::app;
use crate::tabs::contracts;
use crate::tabs::l10n::{
    fmt_label, fmt_time, fmt_time_smart, tt, tt_with, ConfirmDialog, Drawer, Modal,
};
use af_web_core::api::{api_url, percent_encode_header_component, ApiClient};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

mod details;
mod library;
mod session;
pub(super) use details::*;
pub(super) use library::*;
pub(super) use session::*;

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
pub(in crate::tabs::streaming) fn avatar_initial(name: &str) -> String {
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
pub(in crate::tabs::streaming) fn play_method_tone(method_token: &str) -> Option<&'static str> {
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

/// Stable row key for a projected provider row in keyed `<For>` lists (A2.2).
pub(super) fn provider_view_row_key(server: &ProviderStatusView) -> String {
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
    context: crate::state::AppContext,
    issues: &[ProviderStatusView],
) -> String {
    issues
        .iter()
        .filter_map(|server| {
            let issue_key =
                provider_connection_issue(&server.status, server.error_message.as_deref())?;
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
pub(super) fn format_live_mbps(context: crate::state::AppContext, mbps: f64) -> String {
    let loc = crate::tabs::l10n::locale(context);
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
    context: crate::state::AppContext,
    bits_per_second: f64,
) -> String {
    if !bits_per_second.is_finite() || bits_per_second < 0.0 {
        return String::new();
    }
    let kbps = (bits_per_second / 1_000.0).round();
    if kbps >= 1_000.0 {
        format_live_mbps(context, bits_per_second / 1_000_000.0)
    } else {
        let loc = crate::tabs::l10n::locale(context);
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
    context: crate::state::AppContext,
    fps: f64,
    decimals: usize,
) -> String {
    let loc = crate::tabs::l10n::locale(context);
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
    context: crate::state::AppContext,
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
pub(in crate::tabs::streaming) enum StatSegment {
    Value,
    Unit,
    Sep,
}

/// Splits a localized stat headline like `"63.0 Mbps"`, `"312h 26m"`,
/// `"2.5 TiB"`, `"2 LAN · 1 WAN"`, or `"1 HW · 1 SW"` into segments so numbers
/// stay prominent, units and words render in the quieter `.af-v2-stat-unit`
/// style, and a `"·"` between counts renders as a faint `.af-v2-sep`, without
/// altering `textContent` or catalog translations.
pub(in crate::tabs::streaming) fn split_stat_value_segments(
    text: &str,
) -> Vec<(String, StatSegment)> {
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
pub(in crate::tabs::streaming) fn render_stat_segments(value: &str) -> AnyView {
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
/// details drawer (FS5 / A2.1): integer when >=10 fps, one decimal below 10 fps.
pub(super) fn format_transcode_fps(context: crate::state::AppContext, fps: f64) -> Option<String> {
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
    context: crate::state::AppContext,
    session: &PlaybackSession,
) -> Option<(&'static str, TranscodeRateDisplay)> {
    session
        .transcode_speed
        .filter(|v| v.is_finite() && (*v * 10.0).round() > 0.0)
        .map(|spd| {
            let loc = crate::tabs::l10n::locale(context);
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
            session
                .transcode_fps
                .and_then(|fps| format_transcode_fps(context, fps))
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
pub(super) fn session_card_rate(
    context: crate::state::AppContext,
    session: &PlaybackSession,
) -> Option<String> {
    session
        .bandwidth_mbps
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| format_live_mbps(context, v))
        .or_else(|| {
            session
                .bitrate_bps
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|bps| format_live_bitrate(context, bps))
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
    "af-sessions-grid af-st-sessions empty:hidden"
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
    }
}

/// Formats the headline for the Transcode engine summary tile (FR5-N4):
/// `"None"` when no transcodes are active, otherwise `"{hw} HW · {sw} SW"`
/// (including `"0 HW · 0 SW"` when all transcodes are audio-only, paired with `"N audio-only"`).
pub(super) fn format_transcode_engine_headline(
    context: crate::state::AppContext,
    st: &LiveSummaryStats,
) -> String {
    if st.transcode == 0 {
        tt(context, "None")
    } else {
        let loc = crate::tabs::l10n::locale(context);
        let hw = format_library_count(st.hw_transcodes.max(0) as u64, &loc);
        let sw = format_library_count(st.sw_transcodes.max(0) as u64, &loc);
        tt_with(context, "{hw} HW · {sw} SW", &[("hw", &hw), ("sw", &sw)])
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
    let loc = crate::tabs::l10n::locale(context);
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
    context: crate::state::AppContext,
    s: &PlaybackSession,
) -> SessionCardMediaTokens {
    let has_video = session_has_video(s);
    let container_pipe = format_container_pipeline(&s.container, &s.target_container);
    let video_tokens: Vec<(String, bool)> = if has_video {
        let video_codec =
            format_codec_pipeline(&s.video_codec, &s.target_video_codec, s.is_video_direct);
        let fps_str = s
            .video_framerate
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| format_live_fps(context, v, 2))
            .unwrap_or_default();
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

    let audio_codec =
        format_codec_pipeline(&s.audio_codec, &s.target_audio_codec, s.is_audio_direct);
    let audio_layout = format_audio_layout(&s.audio_layout, &s.audio_channels);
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

        // r5 R2.2: status (and provider) compare case-insensitively.
        let capitalized = vec![ProviderStatus {
            provider: "Jellyfin".into(),
            status: " Connected ".into(),
            ..Default::default()
        }];
        assert!(has_connected_live_provider(&capitalized));
        assert!(!demo_controls_visible(true, &capitalized, false));
        assert!(
            demo_submission_block_reason(true, true, false, &capitalized, false, "seed").is_some()
        );
        assert!(!has_connected_live_provider(&unconfigured));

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

        // Paused session keeps bitrate in same slot (F2) and respects locale decimals/units (A2.1)
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());

            let paused = PlaybackSession {
                state: "paused".into(),
                bandwidth_mbps: "0".into(),
                bitrate_bps: "6400000".into(),
                ..Default::default()
            };
            assert_eq!(
                session_card_rate(context, &paused).as_deref(),
                Some("6.4 Mbps")
            );
            let live_bw = PlaybackSession {
                state: "playing".into(),
                bandwidth_mbps: "48.2".into(),
                ..Default::default()
            };
            assert_eq!(
                session_card_rate(context, &live_bw).as_deref(),
                Some("48.2 Mbps")
            );

            // Transcode speed filters rounds-to-zero and negatives, prefers speed over FPS,
            // and ignores transcode_fps on Plex (OR6/F12)
            let plex = PlaybackSession {
                provider: "plex".into(),
                transcode_speed: Some(4.2),
                transcode_fps: Some(4.2),
                ..Default::default()
            };
            assert_eq!(
                format_transcode_speed(context, &plex),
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
            assert_eq!(format_transcode_speed(context, &old_plex), None);
            let jellyfin_fps = PlaybackSession {
                provider: "jellyfin".into(),
                transcode_speed: None,
                transcode_fps: Some(31.4),
                ..Default::default()
            };
            assert_eq!(
                format_transcode_speed(context, &jellyfin_fps),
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
            assert_eq!(format_transcode_speed(context, &zero_speed), None);
            let low_fps = PlaybackSession {
                provider: "jellyfin".into(),
                transcode_speed: None,
                transcode_fps: Some(5.6),
                ..Default::default()
            };
            assert_eq!(
                format_transcode_speed(context, &low_fps),
                Some((
                    "Transcode FPS",
                    TranscodeRateDisplay::Fps("5.6 fps".to_string())
                ))
            );
            assert_eq!(
                format_transcode_fps(context, 9.96).as_deref(),
                Some("10 fps")
            );
            assert_eq!(
                format_transcode_fps(context, 10.0).as_deref(),
                Some("10 fps")
            );
            assert_eq!(
                format_transcode_fps(context, 31.4).as_deref(),
                Some("31 fps")
            );
            assert_eq!(format_transcode_fps(context, 0.04), None);

            let neg_speed = PlaybackSession {
                provider: "jellyfin".into(),
                transcode_speed: Some(-2.0),
                transcode_fps: Some(-5.0),
                ..Default::default()
            };
            assert_eq!(format_transcode_speed(context, &neg_speed), None);

            // A2.1: German & French locales format Live Mbps, bitrate, speed, and framerate with
            // comma decimals and localized units matching Trends.
            for loc in ["de", "fr"] {
                context.locale.set(loc.into());
                assert_eq!(format_live_mbps(context, 63.0), "63,0 Mbit/s", "{loc}");
                assert_eq!(
                    session_card_rate(context, &live_bw).as_deref(),
                    Some("48,2 Mbit/s"),
                    "{loc}"
                );
                assert_eq!(
                    session_card_rate(context, &paused).as_deref(),
                    Some("6,4 Mbit/s"),
                    "{loc}"
                );
                assert_eq!(
                    format_transcode_speed(context, &plex),
                    Some((
                        "Transcode speed",
                        TranscodeRateDisplay::Multiplier("4,2×".to_string())
                    )),
                    "{loc}"
                );
                assert_eq!(
                    format_live_fps(context, 23.976, 2),
                    format!("23,98 {}", tt(context, "fps")),
                    "{loc}"
                );
            }

            // r4 A2.1: sub-megabit rates use the localized "kbps" unit, not the
            // hard-coded English fallback, and never read "1000 kbps".
            context.locale.set("de".into());
            assert_eq!(
                format_live_bitrate(context, 320_000.0),
                format!("320 {}", tt(context, "kbps"))
            );
            assert_eq!(
                format_live_bitrate(context, 999_600.0),
                format!("1,0 {}", tt(context, "Mbps"))
            );
            assert_eq!(format_live_bitrate(context, 1_500_000.0), "1,5 Mbit/s");
            assert_eq!(format_live_bitrate(context, f64::NAN), "");
            context.locale.set("en".into());
            assert_eq!(format_live_bitrate(context, 320_000.0), "320 kbps");
            assert_eq!(format_live_bitrate(context, 0.0), "0 kbps");
        });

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
            session_client_device_tokens(&multi_origin),
            vec!["Plex Web 4.142.1", "Firefox · Workstation"]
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
            session_client_device_tokens(&walle),
            vec!["WALL·E Player 1.0", "WALL·E TV"]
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

        // Changing only updated_at must leave LiveSummaryStats equal so the KPI strip memo does not rebuild on unchanged polls (A2.4).
        let mut next_poll_dash = server_summary_dash.clone();
        next_poll_dash.live_summary.updated_at = "2026-12-01T20:00:05Z".into();
        next_poll_dash.updated_at = "2026-12-01T20:00:05Z".into();
        assert_eq!(compute_live_summary_stats(&next_poll_dash), srv_stats);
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

            // Unobserved live start is labelled "First seen"; observed start reads "Started"
            // (Contract 1; r5 D14 shortens the mockup label from "Started at").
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
                "Started"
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

            // Contract 14 (NC4-1): the device hardware ID in the Session group's Device
            // fact is admin-only, matching ipAddress redaction in the Network fact (card
            // deviceName remains visible to everyone). r5 D14 folds both into composites.
            let session_keys = DETAIL_GROUPS
                .iter()
                .find(|(name, _)| *name == "Session")
                .map(|(_, keys)| *keys)
                .unwrap();
            assert!(session_keys.contains(&"deviceSummary"));
            assert!(session_keys.contains(&"networkSummary"));
            assert_eq!(detail_label(context, "deviceId"), "Device ID");
            assert_eq!(detail_label(context, "deviceSummary"), "Device");
            let dev_row = json!({
                "sessionId": "s-dev",
                "deviceName": "Pixel 9 Pro",
                "deviceId": "100012587 (G000X)",
                "isLan": false,
                "ipAddress": "198.51.100.89"
            });
            context
                .user
                .set(Some(json!({"id": 2, "username": "viewer", "role": "user"})));
            assert_eq!(detail_value(context, &dev_row, "deviceId"), "");
            assert_eq!(
                detail_value_parts(context, &dev_row, "deviceSummary"),
                vec!["Pixel 9 Pro".to_string()]
            );
            assert_eq!(
                detail_value_parts(context, &dev_row, "networkSummary"),
                vec!["WAN".to_string()]
            );
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            assert_eq!(
                detail_value(context, &dev_row, "deviceId"),
                "100012587 (G000X)"
            );
            assert_eq!(
                detail_value(context, &dev_row, "deviceSummary"),
                "Pixel 9 Pro · 100012587 (G000X)"
            );
            assert_eq!(
                detail_value(context, &dev_row, "networkSummary"),
                "WAN · 198.51.100.89"
            );

            // A2.1: Drawer throughput, bitrate, framerate, progress, and speed follow locale
            // decimal style and localized units in de and fr.
            let drawer_units_row = json!({
                "sessionId": "s-loc",
                "bandwidthMbps": 18.6,
                "bitrateBps": 6400000,
                "videoFramerate": 23.976,
                "transcodeProgressPct": 46.5,
                "transcodeSpeed": 4.2,
                "transcodeFps": 5.6
            });
            for loc in ["de", "fr"] {
                context.locale.set(loc.into());
                assert_eq!(
                    detail_value(context, &drawer_units_row, "bandwidthMbps"),
                    "18,6 Mbit/s",
                    "{loc}"
                );
                assert_eq!(
                    detail_value(context, &drawer_units_row, "bitrateBps"),
                    "6,4 Mbit/s",
                    "{loc}"
                );
                assert_eq!(
                    detail_value(context, &drawer_units_row, "videoFramerate"),
                    format!("23,98 {}", tt(context, "fps")),
                    "{loc}"
                );
                assert_eq!(
                    detail_value(context, &drawer_units_row, "transcodeProgressPct"),
                    "46,5%",
                    "{loc}"
                );
                assert_eq!(
                    detail_value(context, &drawer_units_row, "transcodeSpeed"),
                    "4,2×",
                    "{loc}"
                );
            }
            context.locale.set("en".into());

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

            // FR5-N4: all-audio-only transcode headline reads "0 HW · 0 SW" with "1 audio-only"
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
                "0 HW · 0 SW"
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
                "1 HW · 0 SW"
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
                "0 HW · 0 SW"
            );
            assert!(
                format_transcode_engine_sub_parts(context, &ur_st).is_empty(),
                "unreconciled 0 HW · 0 SW transcodes must not fabricate a 'Software CPU' sub-line"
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
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());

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
                transfer_container,
            } = session_card_media_tokens(context, &music);
            assert!(!has_video);
            assert!(video_tokens.is_empty());
            assert_eq!(transfer_container, None);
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
            // and carries the container token separately for its own Container fact cell (B2.4).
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
                transfer_container,
            } = session_card_media_tokens(context, &music_fixture);
            assert!(!has_video);
            assert!(video_tokens.is_empty());
            assert_eq!(transfer_container, None);
            assert_eq!(audio_container.as_deref(), Some("FLAC → M4A"));
            assert_eq!(
                audio_tokens,
                vec![
                    ("FLAC → AAC".into(), true),
                    ("Stereo (2ch)".into(), true),
                    ("ENG".into(), true),
                ]
            );

            // Distinct container on audio track -> exposed in audio_container for Container cell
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
                transfer_container,
            } = session_card_media_tokens(context, &m4a_track);
            assert!(!has_video);
            assert!(video_tokens.is_empty());
            assert_eq!(transfer_container, None);
            assert_eq!(audio_container.as_deref(), Some("M4A"));
            assert_eq!(
                audio_tokens,
                vec![("ALAC".into(), true), ("Stereo (2ch)".into(), true)]
            );

            // Unknown/empty item type with no video fields also omits VIDEO and moves container to audio_container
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
                transfer_container,
            } = session_card_media_tokens(context, &no_video_fields);
            assert!(!has_video);
            assert!(video_tokens.is_empty());
            assert_eq!(transfer_container, None);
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
                transfer_container,
            } = session_card_media_tokens(context, &music_video);
            assert!(has_video);
            assert_eq!(
                video_tokens,
                vec![("1080p FHD".into(), true), ("HEVC → H.264".into(), true),]
            );
            // r4 B2.3: the container token lives in the Transfer fact on video cards.
            assert_eq!(transfer_container.as_deref(), Some("MKV → MP4"));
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
            // KEEPS VIDEO (its row shows "—"), with the container in Transfer (r4 B2.3), not AUDIO.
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
                transfer_container,
            } = session_card_media_tokens(context, &sparse_movie);
            assert!(has_video);
            assert!(video_tokens.is_empty());
            assert_eq!(transfer_container.as_deref(), Some("MKV → TS"));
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
                video_framerate: Some(23.976),
                container: "mkv".into(),
                audio_codec: "eac3".into(),
                ..Default::default()
            };
            let SessionCardMediaTokens {
                has_video,
                video_tokens,
                audio_container,
                audio_tokens,
                transfer_container,
            } = session_card_media_tokens(context, &movie);
            assert!(has_video);
            assert_eq!(
                video_tokens,
                vec![
                    ("1080p FHD".into(), true),
                    ("HEVC".into(), true),
                    ("23.98 fps".into(), true),
                ]
            );
            assert_eq!(transfer_container.as_deref(), Some("MKV"));
            assert_eq!(audio_container, None);
            assert_eq!(audio_tokens, vec![("E-AC-3".into(), true)]);

            // A2.1: framerate in card video tokens uses locale decimal separator in de.
            context.locale.set("de".into());
            let de_tokens = session_card_media_tokens(context, &movie);
            assert!(de_tokens
                .video_tokens
                .iter()
                .any(|(tok, _)| tok == &format!("23,98 {}", tt(context, "fps"))));
            context.locale.set("en".into());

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
        assert_eq!(tasks[0].format_progress("en").as_deref(), Some("84%"));
        assert!(tasks[0].is_running());
        assert!(tasks[0].is_trickplay());
        let (highlighted, rest) = partition_scheduled_tasks(&tasks);
        assert_eq!(highlighted.len(), 2);
        assert_eq!(highlighted[0].id, "t-trickplay");
        assert_eq!(highlighted[1].id, "t-scan");
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "t-cache");
    }

    #[test]
    fn v2_session_card_helpers_format_avatars_tones_chips_and_stat_segments() {
        assert_eq!(avatar_initial("maya"), "M");
        assert_eq!(avatar_initial("  sam.operator@atlas.example.com"), "S");
        assert_eq!(avatar_initial("42user"), "4");
        assert_eq!(avatar_initial("   "), "?");
        assert_eq!(avatar_initial(""), "?");
        // Real accounts literally named "Unknown" / "Inconnu" / "未知" keep their initial (A2.3).
        assert_eq!(avatar_initial("Unknown"), "U");
        assert_eq!(avatar_initial("Unrecorded"), "U");
        assert_eq!(avatar_initial("Inconnu"), "I");
        assert_eq!(avatar_initial("未知"), "未");
        assert_eq!(avatar_initial("Ursula"), "U");
        // Multi-char uppercase expansion keeps the original single char (A2.5).
        assert_eq!(avatar_initial("ßeta"), "ß");
        assert_eq!(avatar_initial("ﬁle"), "ﬁ");
        // Decomposed grapheme cluster preserves combining mark; emoji & ZWJ stay intact (A2.5).
        assert_eq!(avatar_initial("e\u{0301}lena"), "E\u{0301}");
        assert_eq!(avatar_initial("🔥"), "🔥");
        assert_eq!(avatar_initial("👩‍🚀"), "👩‍🚀");

        assert_eq!(play_method_tone("direct-play"), Some("ok"));
        assert_eq!(play_method_tone("direct-stream"), Some("accent"));
        assert_eq!(play_method_tone("transcode"), Some("warn"));
        assert_eq!(play_method_tone("other"), None);

        // Conversion callout tone (D9 / B2.2): warn only for Transcode, accent for Direct stream.
        assert_eq!(session_conversion_callout_tone("Transcode"), "warn");
        assert_eq!(session_conversion_callout_tone("transcoding"), "warn");
        assert_eq!(session_conversion_callout_tone("DirectStream"), "accent");
        assert_eq!(session_conversion_callout_tone("direct_stream"), "accent");
        assert_eq!(session_conversion_callout_tone("Direct stream"), "accent");
        assert_eq!(session_conversion_callout_tone("DirectPlay"), "accent");
        assert_eq!(session_conversion_callout_tone(""), "accent");

        // Parenthesised server ID split keeps ID unbroken across locales (B2.5).
        assert_eq!(
            split_parenthesised_server_id(
                "Server identity matches Atlas Jellyfin (jf-atlas-01)",
                "jf-atlas-01"
            ),
            Some((
                "Server identity matches Atlas Jellyfin ",
                "(jf-atlas-01)",
                ""
            ))
        );
        assert_eq!(
            split_parenthesised_server_id(
                "服务器身份匹配 Atlas Jellyfin（jf-atlas-01）",
                "jf-atlas-01"
            ),
            Some(("服务器身份匹配 Atlas Jellyfin", "（jf-atlas-01）", ""))
        );
        assert_eq!(
            split_parenthesised_server_id("Server identity matches Atlas", ""),
            None
        );

        // Provider status v2 tones, projection keys, and status summary (A2.9 / B2.7 / A2.2).
        assert_eq!(provider_status_v2_tone("success"), "ok");
        assert_eq!(provider_status_v2_tone("warning"), "warn");
        assert_eq!(provider_status_v2_tone("danger"), "bad");
        assert_eq!(provider_status_v2_tone("muted"), "muted");
        assert_eq!(
            provider_issue_callout_tone_for_status("disconnected"),
            "bad"
        );
        assert_eq!(provider_issue_callout_tone_for_status("degraded"), "warn");
        let issue_a = ProviderStatus {
            provider: "emby".into(),
            name: "Nova Emby".into(),
            server_id: "emby-01".into(),
            status: "disconnected".into(),
            error_message: Some("Connection refused".into()),
            ..Default::default()
        }
        .ui_projection();
        let issue_b = ProviderStatus {
            provider: "plex".into(),
            name: "Archive".into(),
            server_id: String::new(),
            status: "degraded".into(),
            ..Default::default()
        }
        .ui_projection();
        assert_eq!(provider_view_row_key(&issue_a), "emby:emby-01");
        assert_eq!(provider_view_row_key(&issue_b), "plex:archive");
        let summary_owner = Owner::new();
        summary_owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());
            assert_eq!(provider_issue_status_summary(context, &[]), "");
            assert_eq!(
                provider_issue_status_summary(context, &[issue_a.clone(), issue_b.clone()]),
                "Nova Emby: Disconnected; Archive: Degraded"
            );
        });

        // Pipeline arrow splits strictly on " → " and only on pipeline detail fields (A2.6).
        assert_eq!(
            split_pipeline_arrow("HEVC → H.264"),
            Some(("HEVC", "H.264"))
        );
        assert_eq!(split_pipeline_arrow("HEVC→H.264"), None);
        assert_eq!(split_pipeline_arrow("HEVC"), None);
        assert_eq!(
            drawer_value_pipeline_parts("videoCodecPipeline", "HEVC → H.264"),
            Some(("HEVC", "H.264"))
        );
        assert_eq!(
            drawer_value_pipeline_parts("audioCodecPipeline", "FLAC → AAC"),
            Some(("FLAC", "AAC"))
        );
        assert_eq!(
            drawer_value_pipeline_parts("containerPipeline", "MKV → MP4"),
            Some(("MKV", "MP4"))
        );
        // A media title, series, or viewer name containing "→" renders unstyled (A2.6).
        assert_eq!(
            drawer_value_pipeline_parts("itemName", "Point A → Point B"),
            None
        );
        assert_eq!(
            drawer_value_pipeline_parts("seriesName", "East → West"),
            None
        );
        assert_eq!(drawer_value_pipeline_parts("userName", "maya → tv"), None);

        use StatSegment::{Sep, Unit, Value as Num};
        let seg = |text: &str, kind: StatSegment| (text.to_string(), kind);
        assert_eq!(
            split_stat_value_segments("63.0 Mbps"),
            vec![seg("63.0", Num), seg(" Mbps", Unit)]
        );
        assert_eq!(
            split_stat_value_segments("312h 26m"),
            vec![
                seg("312", Num),
                seg("h ", Unit),
                seg("26", Num),
                seg("m", Unit)
            ]
        );
        assert_eq!(
            split_stat_value_segments("2.5 TiB"),
            vec![seg("2.5", Num), seg(" TiB", Unit)]
        );
        assert_eq!(
            split_stat_value_segments("1,234h 26m"),
            vec![
                seg("1,234", Num),
                seg("h ", Unit),
                seg("26", Num),
                seg("m", Unit)
            ]
        );
        assert_eq!(
            split_stat_value_segments("1\u{202f}234 Mbps"),
            vec![seg("1\u{202f}234", Num), seg(" Mbps", Unit)]
        );
        // r5 R2.5: the "·" between two counts is its own faint separator segment.
        assert_eq!(
            split_stat_value_segments("2 LAN · 1 WAN"),
            vec![
                seg("2", Num),
                seg(" LAN ", Unit),
                seg("·", Sep),
                seg(" ", Unit),
                seg("1", Num),
                seg(" WAN", Unit),
            ]
        );
        assert_eq!(
            split_stat_value_segments("1 HW · 1 SW"),
            vec![
                seg("1", Num),
                seg(" HW ", Unit),
                seg("·", Sep),
                seg(" ", Unit),
                seg("1", Num),
                seg(" SW", Unit),
            ]
        );
        // A separator with no surrounding spaces still splits cleanly.
        assert_eq!(
            split_stat_value_segments("2 LAN·1 WAN"),
            vec![
                seg("2", Num),
                seg(" LAN", Unit),
                seg("·", Sep),
                seg("1", Num),
                seg(" WAN", Unit),
            ]
        );
        assert_eq!(split_stat_value_segments("None"), vec![seg("None", Num)]);
        assert_eq!(split_stat_value_segments("—"), vec![seg("—", Num)]);
        // Joining segments preserves exact localized textContent byte-for-byte.
        for sample in [
            "1 HW · 1 SW",
            "1 Matériel · 1 Logiciel",
            "2 Lokal · 1 Extern",
            "2 LAN / 1 WAN",
            "63.0 Mbps",
            "312h 26m",
            "2.5 TiB",
        ] {
            let rejoined: String = split_stat_value_segments(sample)
                .into_iter()
                .map(|(s, _)| s)
                .collect();
            assert_eq!(rejoined, sample);
        }

        let s = PlaybackSession {
            client_name: "Swiftfin".into(),
            app_version: "1.3.2".into(),
            device_name: "Living Room Apple TV 4K".into(),
            server_name: "Atlas Jellyfin".into(),
            ..Default::default()
        };
        assert_eq!(
            session_client_device_tokens(&s),
            vec!["Swiftfin 1.3.2", "Living Room Apple TV 4K"]
        );

        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            assert_eq!(
                session_method_chip_label(context, "DirectPlay", "", None, true),
                "Direct play"
            );
            assert_eq!(
                session_method_chip_label(context, "DirectStream", "", None, true),
                "Direct stream"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "nvenc", Some(false), true),
                "Transcode · HW"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "HW", Some(false), true),
                "Transcode · HW"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "unknown", Some(false), true),
                "Transcode · SW"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "", Some(false), true),
                "Transcode · SW"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "audio-only", Some(true), true),
                "Transcode"
            );
            // Non-live (history) rows with empty or "unknown" hwAccel omit HW/SW suffix (A2.2).
            assert_eq!(
                session_method_chip_label(context, "Transcode", "", Some(false), false),
                "Transcode"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "unknown", Some(false), false),
                "Transcode"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "UNKNOWN", None, false),
                "Transcode"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "software", Some(false), false),
                "Transcode · SW"
            );
            assert_eq!(
                session_method_chip_label(context, "Transcode", "nvenc", Some(false), false),
                "Transcode · HW"
            );
        });
    }

    #[test]
    fn r5_drawer_order_compact_session_numeric_tabular_reasons_dot_and_localized_hw() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());

            // r5 D14 (amended): one group order for every play method, the
            // mockup's Session → Video → Audio → Transcode, then Subtitles and
            // Transfer, which the mockup does not show.
            let names: Vec<&str> = DETAIL_GROUPS.iter().map(|(name, _)| *name).collect();
            assert_eq!(
                names,
                vec![
                    "Session",
                    "Video",
                    "Audio",
                    "Transcode",
                    "Subtitles",
                    "Transfer"
                ]
            );
            // r5 D14: Session is six composite facts in mockup order.
            assert_eq!(
                DETAIL_GROUPS[0].1,
                &[
                    "userName",
                    "clientSummary",
                    "deviceSummary",
                    "networkSummary",
                    "positionSummary",
                    "startedAt"
                ]
            );
            // Nothing disappears: every field the r4 drawer showed is still a group fact,
            // part of a composite, or a fact under "Full playback metadata", once each.
            let mut r4_keys = vec![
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
                "videoResolution",
                "videoRange",
                "videoCodecPipeline",
                "videoFramerate",
                "containerPipeline",
                "audioCodecPipeline",
                "audioLayout",
                "audioLanguage",
                "subtitleCodec",
                "subtitleLanguage",
                "subtitleDelivery",
                "hwAccel",
                "transcodeProgressPct",
                "transcodeSpeed",
                "transcodeFps",
                "transcodeThrottled",
                "bitrateBps",
                "bandwidthMbps",
                "bufferedSecs",
                "sessionDataBytes",
            ];
            r4_keys.sort_unstable();
            // r6 R2.1: the same holds for live sessions and for History rows, whose
            // Record group (after Session) takes its keys out of the metadata facts.
            assert_eq!(drawer_groups(true), DETAIL_GROUPS.to_vec());
            let history_groups = drawer_groups(false);
            assert_eq!(history_groups[0].0, "Session");
            assert_eq!(history_groups[1], HISTORY_RECORD_GROUP);
            assert_eq!(&history_groups[2..], &DETAIL_GROUPS[1..]);
            for is_live in [true, false] {
                let mut shown: Vec<&str> = drawer_groups(is_live)
                    .iter()
                    .flat_map(|(_, keys)| keys.iter().copied())
                    .flat_map(|key| {
                        if is_composite_detail_key(key) {
                            composite_part_keys(key).to_vec()
                        } else {
                            vec![key]
                        }
                    })
                    .chain(drawer_metadata_keys(is_live))
                    .collect();
                shown.sort_unstable();
                let before = shown.len();
                shown.dedup();
                assert_eq!(
                    before,
                    shown.len(),
                    "a field renders twice (live: {is_live})"
                );
                assert_eq!(shown, r4_keys, "live: {is_live}");
            }
            assert_eq!(drawer_metadata_keys(true), DRAWER_METADATA_KEYS.to_vec());
            for key in HISTORY_RECORD_GROUP.1 {
                assert!(!drawer_metadata_keys(false).contains(key), "{key}");
            }

            // r5 D14 composites on the transcode fixture (Signal Lost).
            let signal_lost = json!({
                "sessionId": "sess-jf-204",
                "provider": "jellyfin",
                "userName": "jordan",
                "clientName": "Jellyfin Android",
                "appVersion": "2.6.3",
                "deviceName": "Pixel 9 Pro",
                "deviceId": "px9-jordan",
                "isLan": false,
                "ipAddress": "198.51.100.89",
                "positionSecs": 1440,
                "durationSecs": 3000,
                "videoResolution": "1080p FHD",
                "videoRange": "SDR",
                "startedAt": "2026-12-02T02:08:00Z",
                "startedAtObserved": true
            });
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            let facts = |row: &Value| -> Vec<(String, String)> {
                drawer_facts(context, row, DETAIL_GROUPS[0].1, false)
                    .into_iter()
                    .map(|fact| (fact.label, fact.parts.join(" · ")))
                    .collect()
            };
            let session = facts(&signal_lost);
            let pairs: Vec<(&str, &str)> = session
                .iter()
                .take(5)
                .map(|(label, value)| (label.as_str(), value.as_str()))
                .collect();
            assert_eq!(
                pairs,
                vec![
                    ("Viewer", "jordan"),
                    ("Client", "Jellyfin Android · 2.6.3"),
                    ("Device", "Pixel 9 Pro · px9-jordan"),
                    ("Network", "WAN · 198.51.100.89"),
                    ("Position", "24:00 of 50:00"),
                ]
            );
            assert_eq!(session[5].0, "Started");
            assert_eq!(session.len(), 6);
            // r6 R2.2: composite facts keep a raw-value tooltip built from their
            // parts' stored values; one shown exactly as stored gets none.
            let precise: Vec<Option<String>> =
                drawer_facts(context, &signal_lost, DETAIL_GROUPS[0].1, false)
                    .into_iter()
                    .map(|fact| fact.precise)
                    .collect();
            assert_eq!(precise[0], None, "Viewer");
            assert_eq!(precise[1], None, "Client");
            assert_eq!(precise[2], None, "Device");
            assert_eq!(precise[3].as_deref(), Some("false / 198.51.100.89"));
            assert_eq!(precise[4].as_deref(), Some("1440 / 3000"));
            assert_eq!(precise[5].as_deref(), Some("2026-12-02T02:08:00Z"));
            assert_eq!(
                composite_tooltip_raw(context, &json!({"positionSecs": 61.5}), "positionSummary")
                    .as_deref(),
                Some("61.5")
            );

            // r6 R2.1: a History row (no sessionId) shows its record in the first
            // view, as a Record group after Session, with the History grid's names.
            let history_row = json!({
                "provider": "jellyfin",
                "userName": "jordan",
                "durationSecs": 3000,
                "watchedSecs": 1800,
                "provenance": "observed",
                "timestampCertainty": "exact",
                "byteAccuracy": "estimated",
                "policyStatus": "included",
                "startedAt": "2026-12-02T02:08:00Z"
            });
            assert!(!is_live_session_row(&history_row));
            assert!(is_live_session_row(&signal_lost));
            let record = drawer_facts(context, &history_row, HISTORY_RECORD_GROUP.1, false);
            assert_eq!(record.len(), 5);
            assert_eq!(record[0].label, tt(context, "Watch time"));
            assert_eq!(record[1].label, tt(context, "Evidence"));
            assert_eq!(record[4].label, tt(context, "Policy"));
            assert_eq!(
                record[1].parts,
                vec![detail_value(context, &history_row, "provenance")]
            );
            let history_meta: Vec<String> =
                drawer_facts(context, &history_row, &drawer_metadata_keys(false), false)
                    .into_iter()
                    .map(|fact| fact.label)
                    .collect();
            assert_eq!(history_meta, vec![tt(context, "Provider")]);
            // Admin-only parts stay out of the tooltip for members.
            context.user.set(Some(
                json!({"id": 2, "username": "member", "role": "member"}),
            ));
            assert_eq!(
                composite_tooltip_raw(context, &signal_lost, "networkSummary").as_deref(),
                Some("false")
            );
            assert_eq!(
                composite_tooltip_raw(context, &signal_lost, "deviceSummary"),
                None
            );
            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            assert_eq!(
                detail_value(context, &signal_lost, "videoResolutionSummary"),
                "1080p FHD · SDR"
            );
            assert_eq!(
                detail_label_for_row(context, &signal_lost, "videoResolutionSummary"),
                detail_label(context, "videoResolution")
            );
            // A composite missing its leading field takes the label of what it shows.
            let sparse =
                json!({"sessionId": "s-sparse", "durationSecs": 3000, "videoRange": "HDR10"});
            assert_eq!(detail_value(context, &sparse, "positionSummary"), "50:00");
            assert_eq!(
                detail_label_for_row(context, &sparse, "positionSummary"),
                detail_label(context, "durationSecs")
            );
            assert_eq!(
                detail_value(context, &sparse, "videoResolutionSummary"),
                "HDR10"
            );
            assert_eq!(
                detail_label_for_row(context, &sparse, "videoResolutionSummary"),
                detail_label(context, "videoRange")
            );
            assert!(detail_value_parts(context, &sparse, "clientSummary").is_empty());
            // An ended session's metadata State reads "Ended".
            let ended_state = drawer_facts(
                context,
                &json!({"sessionId": "s-end", "state": "playing"}),
                &DRAWER_METADATA_KEYS,
                true,
            );
            assert_eq!(ended_state.len(), 1);
            assert_eq!(ended_state[0].parts, vec![tt(context, "Ended")]);

            // B2.4: tabular figures only on numeric values, never on identifiers or words.
            for key in [
                "positionSecs",
                "startedAt",
                "bitrateBps",
                "sessionDataBytes",
                "transcodeProgressPct",
            ] {
                assert!(is_numeric_detail_key(key), "{key}");
            }
            for key in [
                "serverId",
                "deviceId",
                "deviceName",
                "subtitleDelivery",
                "appVersion",
                "ipAddress",
                "hwAccel",
            ] {
                assert!(!is_numeric_detail_key(key), "{key}");
            }

            // B2.5: drawer reasons use the cards' " · " separator.
            assert_eq!(
                transcode_reasons(&json!([
                    "VideoCodecNotSupported",
                    "ContainerBitrateExceedsLimit"
                ])),
                format!(
                    "{} · {}",
                    fmt_label("VideoCodecNotSupported"),
                    fmt_label("ContainerBitrateExceedsLimit")
                )
            );
            assert!(!transcode_reasons(&json!("A,B")).contains(", "));

            // A2.3: the drawer's hardware value uses the same localized "HW" as the card chip.
            let nvenc = json!({"sessionId": "s-hw", "playMethod": "Transcode", "hwAccel": "nvenc"});
            let literal = json!({"sessionId": "s-hw2", "playMethod": "Transcode", "hwAccel": "HW"});
            assert_eq!(detail_value(context, &nvenc, "hwAccel"), "HW · NVENC");
            context.locale.set("de".into());
            let hw = tt(context, "HW");
            assert_eq!(
                detail_value(context, &nvenc, "hwAccel"),
                format!("{hw} · NVENC")
            );
            assert_eq!(detail_value(context, &literal, "hwAccel"), hw);
            assert_eq!(hw, "Hardware");

            // Issue #20: grouped drawer facts drop the section prefix ("Video resolution" -> "Resolution")
            // while keeping the descriptive label in `aria_label` and in "Full playback metadata".
            context.locale.set("en".into());
            let video_sample = json!({
                "sessionId": "s-v",
                "videoResolution": "1080p FHD",
                "videoRange": "SDR",
                "videoCodec": "HEVC",
                "targetVideoCodec": "H264"
            });
            let grouped_video =
                drawer_facts_for_group(context, &video_sample, DETAIL_GROUPS[1].1, false, Some("Video"));
            assert_eq!(grouped_video[0].label, "Resolution");
            assert_eq!(grouped_video[0].aria_label.as_deref(), Some("Video resolution"));
            assert_eq!(grouped_video[1].label, "Codec");
            assert_eq!(grouped_video[1].aria_label.as_deref(), Some("Video codec"));
            let grouped_transcode = drawer_facts_for_group(
                context,
                &json!({"sessionId": "s-tc", "playMethod": "Transcode", "hwAccel": "nvenc", "transcodeProgressPct": 50, "transcodeSpeed": 2.5, "transcodeThrottled": true}),
                DETAIL_GROUPS[3].1,
                false,
                Some("Transcode"),
            );
            assert_eq!(
                grouped_transcode.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(),
                vec!["Engine", "Progress", "Speed", "Throttled"]
            );
            assert_eq!(
                grouped_transcode[0].aria_label.as_deref(),
                Some("Transcode engine")
            );
            let grouped_transcode_fps = drawer_facts_for_group(
                context,
                &json!({"sessionId": "s-tc-fps", "provider": "jellyfin", "playMethod": "Transcode", "hwAccel": "nvenc", "transcodeFps": 60}),
                DETAIL_GROUPS[3].1,
                false,
                Some("Transcode"),
            );
            assert_eq!(
                grouped_transcode_fps.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(),
                vec!["Engine", "FPS"]
            );
            assert_eq!(
                grouped_transcode_fps[1].aria_label.as_deref(),
                Some("Transcode FPS")
            );
            let meta_facts = drawer_facts(context, &video_sample, &["videoCodec", "hwAccel"], false);
            assert_eq!(meta_facts[0].label, "Video codec");
            assert_eq!(meta_facts[0].aria_label, None);
        });
    }
}
