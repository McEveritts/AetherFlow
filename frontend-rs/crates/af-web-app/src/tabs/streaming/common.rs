//! Shared evidence formatting and browser download helpers.
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::spawn_local;
pub(super) fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}
pub(super) fn recorded(locale: &str, value: &Value, key: &str) -> String {
    let value = text(value, key);
    af_web_core::i18n::translate(
        locale,
        if value.trim().is_empty() {
            "Unrecorded"
        } else {
            &value
        },
    )
}
pub(super) fn duration(locale: &str, seconds: Option<f64>) -> String {
    match seconds.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => af_web_core::i18n::translate_with(
            locale,
            "{hours}h {minutes}m",
            &[
                ("hours", &(v as u64 / 3600).to_string()),
                ("minutes", &(v as u64 % 3600 / 60).to_string()),
            ],
        ),
        None => af_web_core::i18n::translate(locale, "Unrecorded"),
    }
}
pub(super) fn timestamp(raw: &str) -> Option<i64> {
    let mut value = raw.trim().replace(' ', "T");
    if value.is_empty() {
        return None;
    }
    if value.len() == 10 {
        value.push_str("T00:00:00Z");
    } else if !value.ends_with('Z')
        && !value
            .get(10..)
            .is_some_and(|s| s.contains('+') || s.contains('-'))
    {
        value.push('Z');
    }
    let millis = js_sys::Date::parse(&value);
    millis.is_finite().then_some(millis as i64)
}
pub(super) fn js_error(value: JsValue) -> String {
    value
        .as_string()
        .unwrap_or_else(|| "Browser download failed".into())
}
pub(super) fn download_blob(blob: &web_sys::Blob, filename: &str) -> Result<(), String> {
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("Browser document unavailable")?;
    let body = document.body().ok_or("Browser document body unavailable")?;
    let url = web_sys::Url::create_object_url_with_blob(blob).map_err(js_error)?;
    let result = (|| {
        let link = document
            .create_element("a")
            .map_err(js_error)?
            .dyn_into::<web_sys::HtmlElement>()
            .map_err(|_| "Download element is unavailable".to_string())?;
        link.set_attribute("href", &url).map_err(js_error)?;
        link.set_attribute("download", filename).map_err(js_error)?;
        link.set_hidden(true);
        body.append_child(&link).map_err(js_error)?;
        link.click();
        link.remove();
        Ok(())
    })();
    // Let the browser consume the URL before revoking it, including on Safari.
    spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(1500).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    result
}
pub(super) fn download_text(content: &str, mime: &str, filename: &str) -> Result<(), String> {
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(content));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob =
        web_sys::Blob::new_with_str_sequence_and_options(&parts, &options).map_err(js_error)?;
    download_blob(&blob, filename)
}

pub(super) fn display(context: crate::state::AppContext, value: &str) -> String {
    crate::tabs::l10n::tt(
        context,
        if value.trim().is_empty() {
            "Unrecorded"
        } else {
            value
        },
    )
}

/// Fills a ` · `-separated catalog template and leaves out every part whose
/// value is unknown, so a line never reads `a · · b` or ends in a separator.
/// An empty result means nothing is known; the caller then shows nothing.
pub(super) fn join_known(template: &str, params: &[(&str, &str)]) -> String {
    template
        .split(" · ")
        .filter_map(|part| {
            let mut filled = String::with_capacity(part.len());
            let mut rest = part;
            while let Some(start) = rest.find('{') {
                filled.push_str(&rest[..start]);
                let Some(end) = rest[start..].find('}') else {
                    break;
                };
                let name = &rest[start + 1..start + end];
                match params.iter().find(|(key, _)| *key == name) {
                    Some((_, value)) if value.trim().is_empty() => return None,
                    Some((_, value)) => filled.push_str(value.trim()),
                    None => filled.push_str(&rest[start..=start + end]),
                }
                rest = &rest[start + end + 1..];
            }
            filled.push_str(rest);
            Some(filled)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A bit rate for people: `48.2 Mbps`, or `320 kbps` below one megabit.
pub(super) fn bitrate(bits_per_second: f64) -> String {
    if !bits_per_second.is_finite() || bits_per_second < 0.0 {
        return String::new();
    }
    if bits_per_second >= 1_000_000.0 {
        format!("{:.1} Mbps", bits_per_second / 1_000_000.0)
    } else {
        format!("{:.0} kbps", bits_per_second / 1_000.0)
    }
}

/// Normalizes video and audio codec tokens consistently across live cards,
/// top titles, and analytics breakdowns.
pub(super) fn codec_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "h.265" | "x265" | "hev1" | "hvc1" | "hevc / h.265" | "h.265 / hevc"
        | "h265 / hevc" => "HEVC".to_string(),
        "h264" | "avc" | "avc1" | "x264" | "h.264" | "h.264 / avc" | "avc / h.264" => {
            "H.264".to_string()
        }
        "av1" | "av01" => "AV1".to_string(),
        "vp9" | "vp09" => "VP9".to_string(),
        "vp8" => "VP8".to_string(),
        "mpeg2video" | "mpeg2" | "mpeg-2" => "MPEG-2".to_string(),
        "mpeg4" | "mpeg-4" => "MPEG-4".to_string(),
        "vc1" | "vc-1" => "VC-1".to_string(),
        "truehd" => "TrueHD".to_string(),
        "eac3" | "ec3" | "ec-3" | "e-ac-3" | "dd+" | "ddp" => "E-AC-3".to_string(),
        "ac3" | "ac-3" | "dd" => "AC-3".to_string(),
        "ac4" | "ac-4" => "AC-4".to_string(),
        "dts" | "dca" => "DTS".to_string(),
        "dts-hd ma" | "dtshd_ma" | "dts-hd.ma" | "dts-hd" => "DTS-HD MA".to_string(),
        "dts-hd hra" | "dtshd_hra" => "DTS-HD HRA".to_string(),
        "dts:x" | "dtsx" => "DTS:X".to_string(),
        "aac" | "mp4a" => "AAC".to_string(),
        "flac" => "FLAC".to_string(),
        "opus" => "Opus".to_string(),
        "vorbis" => "Vorbis".to_string(),
        "mp3" => "MP3".to_string(),
        "mp2" => "MP2".to_string(),
        "pcm" | "lpcm" | "pcm_s16le" | "pcm_s24le" => "PCM".to_string(),
        "alac" => "ALAC".to_string(),
        "unknown" => "Unknown".to_string(),
        _ => trimmed.to_ascii_uppercase(),
    }
}

/// Returns `true` when `raw` identifies an audio-only codec (or `"Audio / ..."`
/// bucket) that does not belong in a video codec breakdown.
pub(super) fn is_audio_only_codec(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "audio" || lower.starts_with("audio /") || lower.starts_with("audio/") {
        return true;
    }
    matches!(
        codec_label(trimmed).as_str(),
        "TrueHD"
            | "E-AC-3"
            | "AC-3"
            | "AC-4"
            | "DTS"
            | "DTS-HD MA"
            | "DTS-HD HRA"
            | "DTS:X"
            | "AAC"
            | "FLAC"
            | "Opus"
            | "Vorbis"
            | "MP3"
            | "MP2"
            | "PCM"
            | "ALAC"
            | "WMA"
            | "WMAPRO"
            | "APE"
            | "WAV"
            | "DSD"
            | "MLP"
            | "OGG"
            | "M4A"
            | "AMR"
            | "SPEEX"
    )
}

/// Returns `true` when `raw` names a real hardware acceleration engine rather
/// than an empty, software/CPU, unknown, or audio-only sentinel (`""`, `"none"`,
/// `"software"`, `"sw"`, `"cpu"`, `"software cpu"`, `"unknown"`, `"audio-only"`,
/// `"audio only"`, `"audio_only"`).
pub(super) fn is_hardware_accel(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_audio_only_hw_accel(trimmed) {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "none" | "software" | "sw" | "cpu" | "software cpu" | "unknown"
    )
}

/// Returns `true` when `raw` is the audio-only transcode sentinel (`"audio-only"`,
/// or its display/SQL breakdown form `"audio only"` / `"audio_only"`).
pub(super) fn is_audio_only_hw_accel(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "audio-only" | "audio only" | "audio_only"
    )
}

/// Canonical transcode acceleration classification shared by live cards,
/// live summary tiles, session drawers, and analytics breakdowns
/// (Contracts 8, 12, and 13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HwDisplay {
    /// Video transcode accelerated by a named hardware engine (uppercased, e.g. `"NVENC"`, `"HW"`).
    Hardware(String),
    /// Video transcode running in software/CPU, or a live transcode whose engine is unknown/empty.
    Software,
    /// Audio-only transcode where video is direct-copied (`is_video_direct == Some(true)`
    /// or `hw_accel` is the `"audio-only"` sentinel).
    AudioOnly,
    /// Not a transcode session (DirectPlay, DirectStream, or empty play method).
    None,
}

/// Classifies a session's transcode acceleration across cards, summary tiles,
/// drawers, and breakdown labels (Contracts 12 & 13).
pub(super) fn hw_accel_display(
    play_method: &str,
    hw_accel: &str,
    is_video_direct: Option<bool>,
) -> HwDisplay {
    let is_transcode = matches!(
        play_method.trim().to_ascii_lowercase().as_str(),
        "transcode" | "transcoding"
    );
    if !is_transcode {
        return HwDisplay::None;
    }
    if is_video_direct == Some(true) || is_audio_only_hw_accel(hw_accel) {
        return HwDisplay::AudioOnly;
    }
    let trimmed = hw_accel.trim();
    if is_hardware_accel(trimmed) {
        HwDisplay::Hardware(trimmed.to_ascii_uppercase())
    } else {
        HwDisplay::Software
    }
}

/// Allowlist for play methods that have a server-side transcode/remux buffer.
/// DirectPlay, empty, and unknown methods return `false`.
pub(super) fn supports_server_buffer_method(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "transcode" | "transcoding" | "directstream" | "direct_stream" | "direct stream"
    )
}

/// Normalizes video resolutions and resolution breakdown buckets into one shared
/// display family (`"4K UHD"`, `"1440p QHD"`, `"1080p FHD"`, `"720p HD"`, `"SD"`,
/// `"Audio only"`). HDR/SDR tags are never fused into the resolution label.
pub(super) fn resolution_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = trimmed.replace('×', "x").to_ascii_lowercase();
    if normalized == "unknown" {
        return "Unknown".to_string();
    }
    let tokens: Vec<&str> = normalized
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return String::new();
    }
    if tokens[0] == "audio" {
        return "Audio only".to_string();
    }
    for token in &tokens {
        if let Some((w_str, h_str)) = token.split_once('x') {
            if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                if w > 0 || h > 0 {
                    let long = w.max(h);
                    let short = w.min(h);
                    return if long >= 3800 || short >= 2100 {
                        "4K UHD".to_string()
                    } else if long >= 2500 || short >= 1400 {
                        "1440p QHD".to_string()
                    } else if long >= 1900 || short >= 1000 {
                        "1080p FHD".to_string()
                    } else if long >= 1200 || short >= 700 {
                        "720p HD".to_string()
                    } else {
                        "SD".to_string()
                    };
                }
            }
        }
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "4k" | "2160p" | "2160i" | "2160" | "uhd" | "ultrahd"))
        || (tokens.contains(&"ultra") && tokens.contains(&"hd"))
    {
        return "4K UHD".to_string();
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "1440p" | "1440i" | "1440" | "qhd" | "2k"))
        || (tokens.contains(&"quad") && tokens.contains(&"hd"))
    {
        return "1440p QHD".to_string();
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "1080p" | "1080i" | "1080" | "fhd" | "fullhd"))
        || (tokens.contains(&"full") && tokens.contains(&"hd"))
    {
        return "1080p FHD".to_string();
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "720p" | "720i" | "720" | "hd"))
    {
        return "720p HD".to_string();
    }
    if tokens.iter().any(|t| {
        matches!(
            *t,
            "sd" | "576p"
                | "576i"
                | "576"
                | "480p"
                | "480i"
                | "480"
                | "360p"
                | "360"
                | "240p"
                | "240"
        )
    }) {
        return "SD".to_string();
    }
    trimmed.to_string()
}

/// A play method in the catalog's wording, the same as the filters and the
/// breakdown legend use; any other provider value is shown as words.
pub(super) fn play_method_label(context: crate::state::AppContext, raw: &str) -> String {
    let key = match raw.trim() {
        "DirectPlay" => "Direct Play",
        "DirectStream" => "Direct Stream",
        "Transcode" => "Transcode",
        "" => return String::new(),
        other => return value_label(context, other),
    };
    crate::tabs::l10n::tt(context, key)
}

/// A provider value as text: the catalog's wording where it has one (`Movie`,
/// `Unknown`), otherwise the identifier as words (`observed_session`).
pub(super) fn value_label(context: crate::state::AppContext, raw: &str) -> String {
    let raw = raw.trim();
    let translated = crate::tabs::l10n::tt(context, raw);
    if translated == raw {
        crate::tabs::l10n::fmt_label(raw)
    } else {
        translated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos::prelude::*;

    #[test]
    fn nonempty_server_sentinels_and_missing_metadata_follow_locale_changes() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            for sentinel in [
                "Unrecorded",
                "Unavailable",
                "Not configured",
                "Coming soon",
                "Unknown",
                "None",
            ] {
                let label = Memo::new(move |_| display(context, sentinel));
                context.locale.set("en".into());
                assert_eq!(label.get(), sentinel);
                context.locale.set("fr".into());
                assert_ne!(label.get(), sentinel);
                assert_eq!(
                    recorded("fr", &serde_json::json!({"value":sentinel}), "value"),
                    label.get()
                );
            }
            assert_eq!(display(context, ""), "Non enregistré");
            assert_eq!(display(context, "  "), "Non enregistré");
            assert_eq!(display(context, "server-identity"), "server-identity");
        });
    }

    #[test]
    fn known_parts_are_joined_and_unknown_parts_leave_no_separator() {
        let template = "As of {as_of} · expires {expires} · {scope} · {zone}";
        assert_eq!(
            join_known(
                template,
                &[
                    ("as_of", "Nov 28"),
                    ("expires", ""),
                    ("scope", "  "),
                    ("zone", "UTC")
                ],
            ),
            "As of Nov 28 · UTC"
        );
        assert_eq!(
            join_known(
                template,
                &[("as_of", ""), ("expires", ""), ("scope", ""), ("zone", "")],
            ),
            ""
        );
        // A value is inserted as written, even when it looks like a placeholder.
        assert_eq!(
            join_known(
                "{a} / {b} · {c} Mbps",
                &[("a", "{b}"), ("b", "2"), ("c", "")]
            ),
            "{b} / 2"
        );
        assert_eq!(join_known("{a} · {other}", &[("a", "1")]), "1 · {other}");
    }

    #[test]
    fn bit_rates_read_in_megabits_with_one_decimal() {
        assert_eq!(bitrate(48_200_000.0), "48.2 Mbps");
        assert_eq!(bitrate(2_400_000.0), "2.4 Mbps");
        assert_eq!(bitrate(320_000.0), "320 kbps");
        assert_eq!(bitrate(f64::NAN), "");
        assert_eq!(bitrate(-1.0), "");
    }

    #[test]
    fn codec_label_normalizes_video_audio_and_unknown_tokens() {
        for (raw, expected) in [
            ("h264", "H.264"),
            ("AVC", "H.264"),
            ("H.264 / AVC", "H.264"),
            ("hevc", "HEVC"),
            ("h265", "HEVC"),
            ("HEVC / H.265", "HEVC"),
            ("av1", "AV1"),
            ("vp9", "VP9"),
            ("truehd", "TrueHD"),
            ("TRUEHD", "TrueHD"),
            ("eac3", "E-AC-3"),
            ("EAC3", "E-AC-3"),
            ("dd+", "E-AC-3"),
            ("ac3", "AC-3"),
            ("dts", "DTS"),
            ("dca", "DTS"),
            ("dts-hd ma", "DTS-HD MA"),
            ("aac", "AAC"),
            ("flac", "FLAC"),
            ("opus", "Opus"),
            ("pcm", "PCM"),
            ("Unknown", "Unknown"),
            ("unknown", "Unknown"),
            ("  av2  ", "AV2"),
            ("vvc", "VVC"),
            ("", ""),
            ("   ", ""),
        ] {
            assert_eq!(codec_label(raw), expected, "raw={raw:?}");
        }
    }

    #[test]
    fn audio_only_codec_classifier_distinguishes_audio_from_video() {
        for audio in [
            "flac",
            "FLAC",
            "eac3",
            "E-AC-3",
            "truehd",
            "aac",
            "dts",
            "dts-hd ma",
            "opus",
            "mp3",
            "pcm",
            "alac",
            "Audio / FLAC",
            "audio",
        ] {
            assert!(is_audio_only_codec(audio), "expected audio-only: {audio:?}");
        }
        for video in [
            "hevc",
            "HEVC / H.265",
            "h264",
            "H.264 / AVC",
            "av1",
            "vp9",
            "mpeg2video",
            "vc1",
            "vvc",
            "Unknown",
            "",
        ] {
            assert!(
                !is_audio_only_codec(video),
                "expected non-audio-only: {video:?}"
            );
        }
    }

    #[test]
    fn resolution_label_maps_cards_and_breakdowns_to_one_family() {
        for (raw, expected) in [
            ("4K", "4K UHD"),
            ("4K UHD", "4K UHD"),
            ("4K HDR", "4K UHD"),
            ("4K UHD · HDR10", "4K UHD"),
            ("2160p", "4K UHD"),
            ("2160p HDR10", "4K UHD"),
            ("3840x2160", "4K UHD"),
            ("3840×2160", "4K UHD"),
            ("2160x3840", "4K UHD"),
            ("Ultra HD", "4K UHD"),
            ("Ultra-HD", "4K UHD"),
            ("UltraHD", "4K UHD"),
            ("Ultra HD HDR10", "4K UHD"),
            ("1440p", "1440p QHD"),
            ("1440p QHD", "1440p QHD"),
            ("Quad HD", "1440p QHD"),
            ("2560x1440", "1440p QHD"),
            ("1440x2560", "1440p QHD"),
            ("1080p", "1080p FHD"),
            ("1080p FHD", "1080p FHD"),
            ("1080p HDR", "1080p FHD"),
            ("1080i", "1080p FHD"),
            ("Full HD", "1080p FHD"),
            ("1920x1080", "1080p FHD"),
            ("1920×800", "1080p FHD"),
            ("1080x1920", "1080p FHD"),
            ("1080×1920", "1080p FHD"),
            ("1080x1350", "1080p FHD"),
            ("720p", "720p HD"),
            ("720p HD", "720p HD"),
            ("HD", "720p HD"),
            ("1280x720", "720p HD"),
            ("720x1280", "720p HD"),
            ("480p", "SD"),
            ("480p SD", "SD"),
            ("576p", "SD"),
            ("360p", "SD"),
            ("SD", "SD"),
            ("720x480", "SD"),
            ("480x720", "SD"),
            ("Audio / FLAC", "Audio only"),
            ("Audio", "Audio only"),
            ("Audio only", "Audio only"),
            ("audio/mp3", "Audio only"),
            ("Unknown", "Unknown"),
            ("unknown", "Unknown"),
            ("", ""),
            ("   ", ""),
        ] {
            assert_eq!(resolution_label(raw), expected, "raw={raw:?}");
        }
    }

    #[test]
    fn hardware_accel_and_buffer_method_helpers_match_contracts() {
        for non_hw in [
            "",
            "   ",
            "none",
            "NONE",
            "software",
            "SW",
            "cpu",
            "Software CPU",
            "unknown",
            "UNKNOWN",
            "  Unknown  ",
            "audio-only",
            "AUDIO-ONLY",
            "  audio-only ",
            "audio only",
            "Audio Only",
            "audio_only",
            "AUDIO_ONLY",
        ] {
            assert!(!is_hardware_accel(non_hw), "expected non-hw: {non_hw:?}");
        }
        for hw in ["NVENC", "vaapi", "QuickSync", "VideoToolbox", "HW"] {
            assert!(is_hardware_accel(hw), "expected hardware: {hw:?}");
        }
        for audio_only in [
            "audio-only",
            "AUDIO-ONLY",
            "  audio-only ",
            "audio only",
            "Audio only",
            "audio_only",
            "AUDIO_ONLY",
        ] {
            assert!(
                is_audio_only_hw_accel(audio_only),
                "expected audio-only sentinel: {audio_only:?}"
            );
        }
        for non_audio in ["", "software", "unknown", "NVENC", "HW"] {
            assert!(
                !is_audio_only_hw_accel(non_audio),
                "expected non-audio-only: {non_audio:?}"
            );
        }
        for allowed in [
            "Transcode",
            "transcoding",
            "DirectStream",
            "direct_stream",
            "direct stream",
        ] {
            assert!(
                supports_server_buffer_method(allowed),
                "expected allowed: {allowed:?}"
            );
        }
        for denied in ["DirectPlay", "direct_play", "Direct Play", "", "Unknown"] {
            assert!(
                !supports_server_buffer_method(denied),
                "expected denied: {denied:?}"
            );
        }
    }

    #[test]
    fn hw_accel_display_classifies_hardware_software_audio_only_and_none() {
        assert_eq!(
            hw_accel_display("DirectPlay", "NVENC", Some(false)),
            HwDisplay::None
        );
        assert_eq!(
            hw_accel_display("DirectStream", "NVENC", Some(true)),
            HwDisplay::None
        );
        assert_eq!(hw_accel_display("", "NVENC", None), HwDisplay::None);

        // Contract 12: video-direct transcodes or "audio-only" sentinel -> AudioOnly
        assert_eq!(
            hw_accel_display("Transcode", "NVENC", Some(true)),
            HwDisplay::AudioOnly
        );
        assert_eq!(
            hw_accel_display("Transcode", "software", Some(true)),
            HwDisplay::AudioOnly
        );
        assert_eq!(
            hw_accel_display("Transcode", "audio-only", None),
            HwDisplay::AudioOnly
        );
        assert_eq!(
            hw_accel_display("Transcode", "Audio only", Some(false)),
            HwDisplay::AudioOnly
        );
        assert_eq!(
            hw_accel_display("Transcode", "audio_only", Some(false)),
            HwDisplay::AudioOnly
        );
        assert_eq!(
            hw_accel_display("transcoding", "AUDIO-ONLY", None),
            HwDisplay::AudioOnly
        );

        // Contract 13: literal "unknown" and empty/software sentinels -> Software
        for sw in [
            "",
            "unknown",
            "UNKNOWN",
            "none",
            "software",
            "sw",
            "cpu",
            "Software CPU",
        ] {
            assert_eq!(
                hw_accel_display("Transcode", sw, Some(false)),
                HwDisplay::Software,
                "sw={sw:?}"
            );
        }

        // Hardware engines (including legacy Plex literal "HW")
        assert_eq!(
            hw_accel_display("Transcode", "nvenc", Some(false)),
            HwDisplay::Hardware("NVENC".into())
        );
        assert_eq!(
            hw_accel_display("transcoding", " vaapi ", None),
            HwDisplay::Hardware("VAAPI".into())
        );
        assert_eq!(
            hw_accel_display("Transcode", "HW", None),
            HwDisplay::Hardware("HW".into())
        );
    }
}
