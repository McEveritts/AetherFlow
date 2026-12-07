//! Playback session details drawer and its grouped field helpers.
use super::*;

/// Drawer groups in render order (r5 D14 as amended by the coordinator, per
/// `design/shots/drawer-dark.png`): Session → Video → Audio → Transcode →
/// Subtitles → Transfer, for every play method. The mockup shows Session, Video,
/// Audio and Transcode in that order and has no Subtitles or Transfer groups, so
/// those two follow Transcode, which keeps a transcode diagnosis in the first
/// 1080px view. Session holds six composite facts; the `*Summary` keys are drawer
/// pseudo-keys that `detail_value_parts` assembles from several row fields.
pub(super) const DETAIL_GROUPS: [(&str, &[&str]); 6] = [
    (
        "Session",
        &[
            "userName",
            "clientSummary",
            "deviceSummary",
            "networkSummary",
            "positionSummary",
            "startedAt",
        ],
    ),
    (
        "Video",
        &[
            "videoResolutionSummary",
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
        "Subtitles",
        &["subtitleCodec", "subtitleLanguage", "subtitleDelivery"],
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

/// Session fields the drawer header, chips or identity line already show, plus
/// the record's bookkeeping fields (r5 D14). They render as facts inside the
/// collapsed "Full playback metadata" disclosure, above the raw JSON, so the
/// compact Session group loses nothing.
pub(super) const DRAWER_METADATA_KEYS: [&str; 15] = [
    "provider",
    "serverName",
    "serverId",
    "itemType",
    "seriesName",
    "seasonNumber",
    "episodeNumber",
    "state",
    "playMethod",
    "watchedSecs",
    "lastSeenAt",
    "provenance",
    "timestampCertainty",
    "byteAccuracy",
    "policyStatus",
];

/// The "Record" group that History rows (no live session) show right after
/// Session (r6 R2.1): watch time, the evidence trio and the policy status. A
/// table panel under 1370px drops the Evidence and Policy columns, so these
/// must not wait behind the collapsed "Full playback metadata". For these rows
/// the keys leave the metadata facts, so nothing renders twice.
pub(super) const HISTORY_RECORD_GROUP: (&str, &[&str]) = (
    "Record",
    &[
        "watchedSecs",
        "provenance",
        "timestampCertainty",
        "byteAccuracy",
        "policyStatus",
    ],
);

/// A row from a live poll carries a `sessionId`; a canonical History row does not.
pub(in crate::tabs::streaming) fn is_live_session_row(row: &Value) -> bool {
    !text(row, "sessionId").trim().is_empty()
}

/// The drawer groups for a row, in render order. Live sessions use
/// `DETAIL_GROUPS` unchanged; History rows insert the Record group after Session.
pub(super) fn drawer_groups(is_live: bool) -> Vec<(&'static str, &'static [&'static str])> {
    let mut groups = DETAIL_GROUPS.to_vec();
    if !is_live {
        groups.insert(1, HISTORY_RECORD_GROUP);
    }
    groups
}

/// The facts under "Full playback metadata" for a row: every
/// `DRAWER_METADATA_KEYS` entry, minus the Record keys a History row already
/// shows in its first view.
pub(super) fn drawer_metadata_keys(is_live: bool) -> Vec<&'static str> {
    DRAWER_METADATA_KEYS
        .into_iter()
        .filter(|key| is_live || !HISTORY_RECORD_GROUP.1.contains(key))
        .collect()
}

/// Drawer detail keys whose values are numbers that update live or that
/// compare row to row (times, counts, rates, sizes, progress). Only these get
/// tabular figures (r4 B2.4): Inter's `tnum` also widens hyphens, so applying
/// it to every `<dd>` spaced out identifiers ("jf - atlas - 01") and words
/// ("Burn - in").
pub(in crate::tabs::streaming) fn is_numeric_detail_key(key: &str) -> bool {
    matches!(
        key,
        "seasonNumber"
            | "episodeNumber"
            | "positionSecs"
            | "positionSummary"
            | "watchedSecs"
            | "durationSecs"
            | "startedAt"
            | "lastSeenAt"
            | "videoFramerate"
            | "transcodeProgressPct"
            | "transcodeSpeed"
            | "transcodeFps"
            | "bitrateBps"
            | "bandwidthMbps"
            | "bufferedSecs"
            | "sessionDataBytes"
    )
}

/// Returns the ordered keys rendered for a drawer group (FR5-N1 / OC5-1 / FC5-F2 / OC6-6).
/// Audio-only sessions omit the Video group and prepend `containerPipeline` to `DETAIL_GROUPS`'s
/// Audio key list without hard-coding a second copy.
pub(in crate::tabs::streaming) fn drawer_group_keys(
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

pub(super) fn detail_tooltip_raw(row: &Value, key: &str) -> String {
    if matches!(
        key,
        "videoCodecPipeline"
            | "audioCodecPipeline"
            | "containerPipeline"
            | "audioLayout"
            | "subtitleDelivery"
    ) || is_composite_detail_key(key)
    {
        return String::new();
    }
    format_tooltip_raw_value(&row[key])
}

pub(super) fn json_flag(stored: &Value) -> Option<bool> {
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
pub(super) fn detail_label(context: crate::state::AppContext, key: &str) -> String {
    let key = match key {
        "videoCodecPipeline" => "videoCodec",
        "audioCodecPipeline" => "audioCodec",
        "containerPipeline" => "container",
        other => other,
    };
    let named = match key {
        "clientSummary" => "Client",
        "deviceSummary" => "Device",
        "networkSummary" => "Network",
        "positionSummary" => "Position",
        "videoResolutionSummary" => return detail_label(context, "videoResolution"),
        "startedAt" => "Started",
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
        // r6 R2.1: the History grid's column names for the same fields.
        "provenance" => "Evidence",
        "policyStatus" => "Policy",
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

pub(super) fn detail_label_for_row(
    context: crate::state::AppContext,
    row: &Value,
    key: &str,
) -> String {
    if key == "startedAt"
        && !text(row, "sessionId").trim().is_empty()
        && json_flag(&row["startedAtObserved"]) != Some(true)
    {
        return tt(context, "First seen");
    }
    // A composite whose leading field is missing takes the label of the field
    // it actually shows.
    if key == "positionSummary" && detail_value(context, row, "positionSecs").is_empty() {
        return detail_label(context, "durationSecs");
    }
    if key == "videoResolutionSummary" && detail_value(context, row, "videoResolution").is_empty() {
        return detail_label(context, "videoRange");
    }
    detail_label(context, key)
}

fn drawer_short_label_key(group_title: &str, key: &str) -> Option<&'static str> {
    match (group_title, key) {
        ("Video", "videoResolution" | "videoResolutionSummary") => Some("Resolution"),
        ("Video", "videoCodec" | "videoCodecPipeline") => Some("Codec"),
        ("Video", "videoRange") => Some("Range"),
        ("Audio", "audioCodec" | "audioCodecPipeline") => Some("Codec"),
        ("Audio", "audioLayout") => Some("Layout"),
        ("Audio", "audioLanguage") => Some("Language"),
        ("Transcode", "hwAccel") => Some("Engine"),
        ("Transcode", "transcodeProgressPct") => Some("Progress"),
        ("Transcode", "transcodeSpeed") => Some("Speed"),
        ("Transcode", "transcodeFps") => Some("FPS"),
        ("Transcode", "transcodeThrottled") => Some("Throttled"),
        ("Subtitles", "subtitleCodec") => Some("Codec"),
        ("Subtitles", "subtitleLanguage") => Some("Language"),
        ("Subtitles", "subtitleDelivery") => Some("Delivery"),
        _ => None,
    }
}

fn drawer_fact_labels(
    context: crate::state::AppContext,
    row: &Value,
    key: &str,
    group_title: Option<&str>,
) -> (String, Option<String>) {
    let full = detail_label_for_row(context, row, key);
    let resolved_key = if key == "videoResolutionSummary"
        && detail_value(context, row, "videoResolution").is_empty()
    {
        "videoRange"
    } else {
        key
    };
    if let Some(short_key) =
        group_title.and_then(|group| drawer_short_label_key(group, resolved_key))
    {
        let short = tt(context, short_key);
        if short != full {
            return (short, Some(full));
        }
    }
    (full, None)
}

/// Drawer pseudo-keys that join several row fields into one fact (r5 D14).
pub(in crate::tabs::streaming) fn is_composite_detail_key(key: &str) -> bool {
    matches!(
        key,
        "clientSummary"
            | "deviceSummary"
            | "networkSummary"
            | "positionSummary"
            | "videoResolutionSummary"
    )
}

/// The row fields a composite drawer fact joins, in display order. Empty for
/// every other key.
pub(in crate::tabs::streaming) fn composite_part_keys(key: &str) -> &'static [&'static str] {
    match key {
        "clientSummary" => &["clientName", "appVersion"],
        "deviceSummary" => &["deviceName", "deviceId"],
        "networkSummary" => &["isLan", "ipAddress"],
        "positionSummary" => &["positionSecs", "durationSecs"],
        "videoResolutionSummary" => &["videoResolution", "videoRange"],
        _ => &[],
    }
}

/// The raw-value tooltip of a composite fact (r6 R2.2): the stored value of
/// each part it shows, joined with " / " (Position "1440 / 3000"). A part whose
/// stored value is empty contributes its shown value. `None` when every part is
/// shown exactly as stored, as a single fact gets no tooltip then. Redacted parts
/// (device ID, IP address for non-admins) show nothing, so they add nothing here.
pub(super) fn composite_tooltip_raw(
    context: crate::state::AppContext,
    row: &Value,
    key: &str,
) -> Option<String> {
    let mut differs = false;
    let raws: Vec<String> = composite_part_keys(key)
        .iter()
        .filter_map(|part| {
            let shown = detail_value(context, row, part);
            if shown.is_empty() {
                return None;
            }
            let raw = format_tooltip_raw_value(&row[*part]);
            if raw.is_empty() {
                return Some(shown);
            }
            differs |= raw != shown;
            Some(raw)
        })
        .collect();
    differs.then(|| raws.join(" / "))
}

/// A drawer fact's value as display tokens. Composite Session facts return each
/// present part ("Pixel 9 Pro", "px9-jordan"), which render as a wrapping
/// `.af-fact-line` with CSS "·" separators; every other key returns its single
/// `detail_value`. Admin-only parts (device ID, IP address) stay redacted
/// because each part goes through `detail_value`. Empty when nothing was
/// recorded.
pub(super) fn detail_value_parts(
    context: crate::state::AppContext,
    row: &Value,
    key: &str,
) -> Vec<String> {
    let parts_of = |keys: &[&str]| -> Vec<String> {
        keys.iter()
            .map(|part| detail_value(context, row, part))
            .filter(|value| !value.is_empty())
            .collect()
    };
    match key {
        "clientSummary" | "deviceSummary" | "networkSummary" | "videoResolutionSummary" => {
            parts_of(composite_part_keys(key))
        }
        "positionSummary" => {
            let position = detail_value(context, row, "positionSecs");
            let duration = detail_value(context, row, "durationSecs");
            match (position.is_empty(), duration.is_empty()) {
                (false, false) => vec![tt_with(
                    context,
                    "{position} of {duration}",
                    &[("position", &position), ("duration", &duration)],
                )],
                (false, true) => vec![position],
                (true, false) => vec![duration],
                (true, true) => Vec::new(),
            }
        }
        _ => {
            let value = detail_value(context, row, key);
            if value.is_empty() {
                Vec::new()
            } else {
                vec![value]
            }
        }
    }
}

/// A playback field's value for people: rates, durations, times and provider
/// enums are formatted. Empty when nothing was recorded.
pub(super) fn detail_value(context: crate::state::AppContext, row: &Value, key: &str) -> String {
    if is_composite_detail_key(key) {
        return detail_value_parts(context, row, key).join(" · ");
    }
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
            // r4 A2.3: same localized "HW" token as the card chip.
            let hw_label = tt(context, "HW");
            if upper == "HW" {
                hw_label
            } else {
                format!("{hw_label} · {upper}")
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
        ("bitrateBps", Some(bits)) if bits > 0.0 => format_live_bitrate(context, bits),
        ("bitrateBps", _) => String::new(),
        ("bandwidthMbps", Some(megabits)) => format_live_mbps(context, megabits),
        ("bandwidthMbps", _) => String::new(),
        ("sessionDataBytes", Some(bytes)) if bytes > 0.0 => crate::tabs::settings::bytes(bytes),
        ("sessionDataBytes", _) => String::new(),
        ("transcodeProgressPct", Some(pct)) if pct > 0.0 => {
            let loc = crate::tabs::l10n::locale(context);
            format!("{}%", format_locale_decimal(pct, 1, &loc))
        }
        ("transcodeProgressPct", _) => String::new(),
        ("transcodeSpeed", Some(spd)) if (spd * 10.0).round() > 0.0 => {
            let loc = crate::tabs::l10n::locale(context);
            format!("{}×", format_locale_decimal(spd, 1, &loc))
        }
        ("transcodeSpeed", _) => String::new(),
        ("transcodeFps", Some(fps)) => format_transcode_fps(context, fps).unwrap_or_default(),
        ("transcodeFps", _) => String::new(),
        ("videoFramerate", Some(fps)) if fps > 0.0 => format_live_fps(context, fps, 2),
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

/// Formatted transcode reasons list, whether the provider sent a JSON array
/// or one comma-separated string. Empty when the stream is not transcoding.
pub(super) fn transcode_reason_list(stored: &Value) -> Vec<String> {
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
        .collect()
}

/// Transcode reasons as a sentence fragment, whether the provider sent a list
/// or one comma-separated string. Empty when the stream is not transcoding.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn transcode_reasons(stored: &Value) -> String {
    transcode_reason_list(stored).join(" · ")
}

/// Returns `true` only for codec and container pipeline detail keys whose
/// `" → "` arrow should receive amber accenting (A2.6).
pub(super) fn is_pipeline_detail_key(key: &str) -> bool {
    matches!(
        key,
        "videoCodecPipeline" | "audioCodecPipeline" | "containerPipeline"
    )
}

/// Returns the `(left, right)` pipeline halves only for pipeline detail keys,
/// leaving titles, viewer names, or other free-text fields unstyled (A2.6).
#[cfg(test)]
pub(super) fn drawer_value_pipeline_parts<'a>(
    key: &str,
    value: &'a str,
) -> Option<(&'a str, &'a str)> {
    is_pipeline_detail_key(key)
        .then(|| split_pipeline_arrow(value))
        .flatten()
}

/// One drawer fact, ready to render.
pub(super) struct DrawerFact {
    pub(super) label: String,
    pub(super) aria_label: Option<String>,
    pub(super) parts: Vec<String>,
    pub(super) precise: Option<String>,
    pub(super) is_pipeline: bool,
    pub(super) is_numeric: bool,
}

/// Builds the drawer facts for `keys`, skipping fields with nothing recorded.
/// An ended session's `state` reads "Ended" whatever the last poll said.
pub(super) fn drawer_facts_for_group(
    context: crate::state::AppContext,
    row: &Value,
    keys: &[&str],
    ended: bool,
    group_title: Option<&str>,
) -> Vec<DrawerFact> {
    keys.iter()
        .filter_map(|&key| {
            let parts = if key == "state" && ended {
                vec![tt(context, "Ended")]
            } else {
                detail_value_parts(context, row, key)
            };
            if parts.is_empty() {
                return None;
            }
            let precise = if is_composite_detail_key(key) {
                composite_tooltip_raw(context, row, key)
            } else {
                let shown = parts.join(" · ");
                let stored = detail_tooltip_raw(row, key);
                (!stored.is_empty() && stored != shown).then_some(stored)
            };
            let (label, aria_label) = drawer_fact_labels(context, row, key, group_title);
            Some(DrawerFact {
                label,
                aria_label,
                parts,
                precise,
                is_pipeline: is_pipeline_detail_key(key),
                is_numeric: is_numeric_detail_key(key),
            })
        })
        .collect()
}

pub(super) fn drawer_facts(
    context: crate::state::AppContext,
    row: &Value,
    keys: &[&str],
    ended: bool,
) -> Vec<DrawerFact> {
    drawer_facts_for_group(context, row, keys, ended, None)
}

/// Renders drawer facts as `.af-v2-facts` cells. A lone last cell in an odd
/// count spans both columns; a composite value renders as a wrapping
/// `.af-fact-line` so a wrapped line never starts with its "·" separator.
pub(super) fn render_drawer_facts(facts: Vec<DrawerFact>) -> AnyView {
    let count = facts.len();
    facts
        .into_iter()
        .enumerate()
        .map(|(idx, fact)| {
            let cell_cls = if count % 2 == 1 && idx + 1 == count {
                "min-w-0 af-drawer-dl-odd-last"
            } else {
                "min-w-0"
            };
            // r4 B2.4: tabular figures on numeric values only.
            let dd_cls = match (fact.parts.len() > 1, fact.is_numeric) {
                (true, true) => "af-fact-dd break-words tabular-nums",
                (true, false) => "af-fact-dd break-words",
                (false, true) => "break-words tabular-nums",
                (false, false) => "break-words",
            };
            let value = if fact.parts.len() > 1 {
                view! {
                    <div class="af-fact-line">
                        {fact
                            .parts
                            .into_iter()
                            .map(|part| view! {
                                <span class="af-fact-token af-fact-token-wrap">{part}</span>
                            })
                            .collect_view()}
                    </div>
                }
                .into_any()
            } else {
                let single = fact.parts.into_iter().next().unwrap_or_default();
                if fact.is_pipeline {
                    render_pipeline_text(single)
                } else {
                    view! { {single} }.into_any()
                }
            };
            view! {
                <div class=cell_cls>
                    <dt aria-label=fact.aria_label>{fact.label}</dt>
                    <dd class=dd_cls title=fact.precise>
                        {value}
                    </dd>
                </div>
            }
        })
        .collect_view()
        .into_any()
}

#[component]
pub(in crate::tabs::streaming) fn StreamingDetails(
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
    let artwork_url = session_artwork_memo(context, live_session, servers);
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
                    alt=move || {
                        active_row.with(|row| {
                            recorded(&crate::tabs::l10n::locale(context), row, "itemName")
                        })
                    }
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
                        let item_name = active_row.with(|row| {
                            recorded(&crate::tabs::l10n::locale(context), row, "itemName")
                        });
                        tt_with(
                            context,
                            "Artwork unavailable for {item}",
                            &[("item", &item_name)],
                        )
                    }
                    class="af-st-poster-fallback"
                >
                    {move || {
                        let kind = active_row.with(|row| text(row, "itemType"));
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
    let drawer_poster_class = move || {
        if active_row.with(row_has_video) {
            "af-v2-poster af-v2-poster--sm af-st-drawer-poster"
        } else {
            "af-v2-poster af-v2-poster--sm af-v2-poster--sq af-st-drawer-poster"
        }
    };
    view! {
        <div class="af-streaming-drawer" node_ref=drawer_wrap>
            <Drawer open title="Playback session details">
                <div class="af-drawer-shell">
                    <div class="af-st-drawer-hero">
                        <div class=drawer_poster_class>
                            {artwork_view}
                        </div>
                        <div class="af-st-drawer-hero-copy min-w-0">
                            <h3 class="af-item-title af-st-drawer-title break-words min-w-0">
                                {move || {
                                    let loc = crate::tabs::l10n::locale(context);
                                    active_row.with(|row| recorded(&loc, row, "itemName"))
                                }}
                            </h3>
                            {move || {
                                let sub_parts = active_row.with(|row| {
                                    let mut parts = session_episode_subtitle_parts(row);
                                    let viewer = text(row, "userName");
                                    let viewer = viewer.trim();
                                    if !viewer.is_empty() {
                                        parts.push(viewer.to_string());
                                    }
                                    parts
                                });
                                (!sub_parts.is_empty()).then(|| view! {
                                    <div class="af-fact-dd af-st-drawer-sub">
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
                            {move || {
                                let ended = is_ended();
                                let (
                                    raw_state,
                                    raw_method,
                                    hw_accel,
                                    is_video_direct,
                                    is_live,
                                    is_lan,
                                ) = active_row.with(|row| {
                                    (
                                        text(row, "state"),
                                        text(row, "playMethod"),
                                        text(row, "hwAccel"),
                                        json_flag(&row["isVideoDirect"]),
                                        is_live_session_row(row),
                                        json_flag(&row["isLan"]),
                                    )
                                });
                                let (state_token, state_label) = if ended {
                                    ("ended", tt(context, "Ended"))
                                } else if !raw_state.trim().is_empty() {
                                    session_state_label(context, &raw_state)
                                } else {
                                    ("", String::new())
                                };
                                let state_tone = (state_token == "playing").then_some("ok");
                                let method_token = play_method_token(&raw_method);
                                let method_tone = play_method_tone(method_token);
                                let method_label = session_method_chip_label(
                                    context,
                                    &raw_method,
                                    &hw_accel,
                                    is_video_direct,
                                    is_live,
                                );
                                let net_chip = is_lan.map(|is_lan| {
                                    if is_lan {
                                        ("lan", false, tt(context, "LAN"))
                                    } else {
                                        ("wan", true, tt(context, "WAN"))
                                    }
                                });
                                let has_any = !state_label.is_empty()
                                    || !method_label.is_empty()
                                    || net_chip.is_some();
                                has_any.then(|| view! {
                                    <div class="af-st-chips af-st-drawer-chips">
                                        {(!state_label.is_empty()).then(|| {
                                            let icon = match state_token {
                                                "playing" => view! {
                                                    <Icon name=IconName::Play class="af-st-chip-icon" />
                                                }
                                                .into_any(),
                                                "paused" => view! {
                                                    <Icon name=IconName::Pause class="af-st-chip-icon" />
                                                }
                                                .into_any(),
                                                "buffering" => view! {
                                                    <Icon name=IconName::Clock class="af-st-chip-icon" />
                                                }
                                                .into_any(),
                                                "ended" => view! {
                                                    <Icon name=IconName::Square class="af-st-chip-icon" />
                                                }
                                                .into_any(),
                                                _ => ().into_any(),
                                            };
                                            view! {
                                                <span
                                                    class="af-v2-chip af-st-chip af-session-state"
                                                    data-state=state_token
                                                    data-tone=state_tone
                                                    role=ended.then_some("status")
                                                >
                                                    {icon}
                                                    {state_label}
                                                </span>
                                            }
                                        })}
                                        {(!method_label.is_empty()).then(|| view! {
                                            <span
                                                class="af-v2-chip af-st-chip af-method-badge"
                                                data-method=method_token
                                                data-tone=method_tone
                                            >
                                                {method_label}
                                            </span>
                                        })}
                                        {net_chip.map(|(net_token, is_wan, net_label)| view! {
                                            <span
                                                class="af-v2-chip af-st-chip af-net-pill"
                                                data-net=net_token
                                            >
                                                {is_wan.then(|| view! {
                                                    <Icon name=IconName::Globe class="af-st-chip-icon" />
                                                })}
                                                {net_label}
                                            </span>
                                        })}
                                    </div>
                                })
                            }}
                        </div>
                    </div>

                    <div class="af-drawer-body af-v2-scroll min-w-0">
                        {move || {
                            let (id, provider) =
                                active_row.with(|row| (text(row, "serverId"), text(row, "provider")));
                            if id.is_empty() {
                                return view! {
                                    <div class="af-v2-callout af-st-callout af-st-drawer-callout" data-tone="warn">
                                        <Icon name=IconName::CircleAlert class="af-st-callout-icon" />
                                        <span>
                                            {tt(context, "Server identity is unrecorded for this playback record.")}
                                        </span>
                                    </div>
                                }
                                .into_any();
                            }
                            let matched = servers.with(|list| {
                                list.iter()
                                    .find(|s| s.provider == provider && s.server_id == id)
                                    .cloned()
                            });
                            match matched {
                                Some(server) => {
                                    let identity_part = tt_with(
                                        context,
                                        "Server identity matches {name} ({id})",
                                        &[("name", &server.name), ("id", &id)],
                                    );
                                    let status_part = tt(context, provider_status_key(&server.status));
                                    let status_tip = status_part.clone();
                                    let ident_tone = provider_status_v2_tone(provider_status_tone(&server.status));
                                    let identity_view = match split_parenthesised_server_id(&identity_part, &id) {
                                        Some((prefix, paren_id, suffix)) => view! {
                                            <span>{prefix.to_string()}</span>
                                            <span class="af-st-ident-id">{paren_id.to_string()}</span>
                                            {(!suffix.is_empty()).then(|| view! { <span>{suffix.to_string()}</span> })}
                                        }
                                        .into_any(),
                                        None => view! { <span>{identity_part}</span> }.into_any(),
                                    };
                                    view! {
                                        <div class="af-st-drawer-ident" data-tone=ident_tone>
                                            <Icon name=IconName::ShieldCheck class="af-st-ident-icon" />
                                            <p class="af-st-ident-copy min-w-0">
                                                {identity_view}
                                                <span class="af-st-ident-status" title=status_tip>
                                                    <span class="af-v2-sep" aria-hidden="true">{"·"}</span>
                                                    <span>{status_part}</span>
                                                </span>
                                            </p>
                                        </div>
                                    }
                                    .into_any()
                                }
                                None => view! {
                                    <div class="af-v2-callout af-st-callout af-st-drawer-callout" data-tone="bad">
                                        <Icon name=IconName::ShieldAlert class="af-st-callout-icon" />
                                        <span>
                                            {tt_with(context, "Server identity {id} does not match a currently verified server. Check its binding before importing history.", &[("id", &id)])}
                                        </span>
                                    </div>
                                }
                                .into_any(),
                            }
                        }}
                        <div class="af-st-drawer-groups min-w-0">
                            {move || {
                                let ended = is_ended();
                                active_row.with(|row| {
                                    let has_video = row_has_video(row);
                                    let reasons = transcode_reason_list(&row["transcodeReasons"]);
                                    let play_method = text(row, "playMethod");
                                    let reasons_tone =
                                        session_conversion_callout_tone(&play_method);
                                    // r6 R2.1: History rows add the Record group after Session.
                                    drawer_groups(is_live_session_row(row))
                                        .into_iter()
                                        .filter_map(|(group_title, default_keys)| {
                                            let keys = drawer_group_keys(
                                                group_title,
                                                default_keys,
                                                has_video,
                                            );
                                            let facts = drawer_facts_for_group(
                                                context,
                                                row,
                                                &keys,
                                                ended,
                                                Some(group_title),
                                            );
                                            let show_reasons =
                                                group_title == "Transcode" && !reasons.is_empty();
                                            (!facts.is_empty() || show_reasons).then(|| {
                                                let reasons_tokens = reasons.clone();
                                                view! {
                                                    <section class="af-drawer-group min-w-0">
                                                        <h4 class="af-drawer-group-title">
                                                            {tt(context, group_title)}
                                                        </h4>
                                                        <dl class="af-v2-facts af-drawer-dl">
                                                            {render_drawer_facts(facts)}
                                                            {show_reasons.then(|| view! {
                                                                <div
                                                                    class="min-w-0 af-drawer-dl-full af-v2-callout af-st-drawer-reasons"
                                                                    data-tone=reasons_tone
                                                                >
                                                                    <dt class="af-v2-callout-title af-st-tc-head">
                                                                        <Icon name=IconName::Cpu class="af-st-tc-icon" />
                                                                        <span>{tt(context, "Transcode reasons")}</span>
                                                                    </dt>
                                                                    <dd class="af-fact-dd break-words af-st-tc-reasons">
                                                                        <div class="af-fact-line">
                                                                            {reasons_tokens
                                                                                .into_iter()
                                                                                .map(|reason| view! {
                                                                                    <span class="af-fact-token af-fact-token-wrap">
                                                                                        {reason}
                                                                                    </span>
                                                                                })
                                                                                .collect_view()}
                                                                        </div>
                                                                    </dd>
                                                                </div>
                                                            })}
                                                        </dl>
                                                    </section>
                                                }
                                            })
                                        })
                                        .collect_view()
                                })
                            }}
                        </div>
                        <details class="af-v2-disclosure af-st-drawer-meta">
                            <summary class="af-disclosure af-st-drawer-meta-sum">
                                <Icon name=IconName::ChevronDown class="af-st-disc-chev" />
                                <span>{move || tt(context, "Full playback metadata")}</span>
                            </summary>
                            // r5 D14: header, chip and identity-line values plus the
                            // record's bookkeeping fields, so the compact Session
                            // group drops nothing. r6 R2.1: a History row's Record
                            // facts are in its first view instead.
                            {move || {
                                let ended = is_ended();
                                let facts = active_row.with(|row| {
                                    let keys = drawer_metadata_keys(is_live_session_row(row));
                                    drawer_facts(context, row, &keys, ended)
                                });
                                (!facts.is_empty()).then(|| view! {
                                    <dl class="af-v2-facts af-drawer-dl af-st-drawer-meta-facts">
                                        {render_drawer_facts(facts)}
                                    </dl>
                                })
                            }}
                            <pre class="af-v2-code af-code af-v2-scroll af-st-drawer-code">
                                {move || formatted_metadata.get()}
                            </pre>
                        </details>
                    </div>
                    <Show when=controllable>
                        <footer class="af-drawer-footer">
                            <div class="af-actions af-drawer-actions af-st-drawer-ctl">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    disabled=move || busy.get() || is_ended() || is_paused()
                                    on:click=move |_| command.run("pause".into())
                                >
                                    <Icon name=IconName::Pause class="af-st-btn-icon" />
                                    <span>{move || tt(context, "Pause")}</span>
                                </button>
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    disabled=move || busy.get() || is_ended() || is_playing()
                                    on:click=move |_| command.run("resume".into())
                                >
                                    <Icon name=IconName::Play class="af-st-btn-icon" />
                                    <span>{move || tt(context, "Resume")}</span>
                                </button>
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-tone="danger"
                                    disabled=move || busy.get() || is_ended()
                                    on:click=move |_| stop_confirm.set(true)
                                >
                                    <Icon name=IconName::Square class="af-st-btn-icon" />
                                    <span>{move || tt(context, "Stop")}</span>
                                </button>
                            </div>
                            <Show when=move || live_session.with(|s| s.can_send_message)>
                                <div class="af-drawer-message-row af-st-drawer-msg">
                                    <label class="af-drawer-message-field">
                                        <span class="sr-only">
                                            {move || tt(context, "Message viewer")}
                                        </span>
                                        <input
                                            class="af-v2-input af-st-drawer-input"
                                            placeholder=move || tt(context, "Message viewer")
                                            disabled=move || busy.get() || is_ended()
                                            prop:value=move || message.get()
                                            on:input=move |e| message.set(event_target_value(&e))
                                        />
                                    </label>
                                    <span id="streaming-drawer-send-desc" class="sr-only">
                                        {move || tt(context, "Send on-screen message")}
                                    </span>
                                    <button
                                        type="button"
                                        class="af-v2-btn-primary af-v2-btn-primary--sm af-st-drawer-send"
                                        aria-describedby="streaming-drawer-send-desc"
                                        disabled=move || {
                                            busy.get()
                                                || is_ended()
                                                || message.get().trim().is_empty()
                                        }
                                        on:click=move |_| command.run("message".into())
                                    >
                                        <Icon name=IconName::Send class="af-st-btn-icon" />
                                        <span>{move || tt(context, "Send")}</span>
                                    </button>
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
