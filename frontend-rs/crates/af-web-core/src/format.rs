//! Human-readable forms of machine values: timestamps, byte counts and
//! identifiers. Every screen formats through here, so the same value reads the
//! same way wherever it appears.
use crate::charts::{parse_utc_timestamp_str_ms, utc_components_from_ms};

pub use crate::charts::format_bytes_localized as format_bytes;

/// Shown where a value is absent, instead of an empty gap.
pub const EMPTY_VALUE: &str = "—";

/// Decimal storage capacities, as labelled on disks (1 TB = 1,000 GB).
pub fn format_decimal_bytes(bytes: f64, locale: &str) -> String {
    if !bytes.is_finite() || bytes < 0.0 {
        return crate::i18n::translate(locale, "Unavailable");
    }
    let units = if locale == "fr" {
        ["o", "ko", "Mo", "Go", "To", "Po"]
    } else {
        ["B", "kB", "MB", "GB", "TB", "PB"]
    };
    let mut value = bytes;
    let mut tier = 0;
    while value >= 1000.0 && tier < units.len() - 1 {
        value /= 1000.0;
        tier += 1;
    }
    let mut number = if tier == 0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    };
    if matches!(locale, "de" | "dk" | "es" | "fr") {
        number = number.replace('.', ",");
    }
    format!("{number} {}", units[tier])
}

/// True when `raw` has the shape of a machine timestamp such as
/// `2026-11-28T18:26:21.316Z` or `2026-11-28 18:26:21`. Free text, bare numbers
/// and dates without a time are left alone.
pub fn looks_like_timestamp(raw: &str) -> bool {
    let bytes = raw.trim().as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    (19..=40).contains(&bytes.len())
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && matches!(bytes[10], b'T' | b' ')
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
}

/// A timestamp in the viewer's language and time zone: `Nov 28, 6:26 PM` in the
/// current year, `Jul 31, 2025, 6:38 PM` otherwise. `None` when `raw` is not a
/// timestamp, so callers can fall back to the original text.
pub fn format_timestamp(raw: &str, locale: &str) -> Option<String> {
    if !looks_like_timestamp(raw) {
        return None;
    }
    parse_utc_timestamp_str_ms(raw).map(|ms| format_timestamp_ms(ms, locale))
}

/// [`format_timestamp`] for a Unix time in milliseconds.
pub fn format_timestamp_ms(timestamp_ms: f64, locale: &str) -> String {
    if !timestamp_ms.is_finite() {
        return EMPTY_VALUE.into();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms));
        let options = js_sys::Object::new();
        let set = |key: &str, value: &str| {
            let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
        };
        set("month", "short");
        set("day", "numeric");
        set("hour", "numeric");
        set("minute", "2-digit");
        if date.get_full_year() != js_sys::Date::new_0().get_full_year() {
            set("year", "numeric");
        }
        let text = String::from(date.to_locale_string(crate::i18n::bcp47_tag(locale), &options));
        if !text.trim().is_empty() {
            return text;
        }
    }
    let _ = locale;
    match utc_components_from_ms(timestamp_ms) {
        Some((year, month, day, hour, minute, _)) => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
        }
        None => EMPTY_VALUE.into(),
    }
}

/// Display text for a value that may be a timestamp: timestamps are localised,
/// anything else is returned unchanged.
pub fn humanize_value(raw: &str, locale: &str) -> String {
    format_timestamp(raw, locale).unwrap_or_else(|| raw.to_owned())
}

/// `raw`, or the empty-value mark when there is nothing to show.
pub fn or_empty_mark(raw: &str) -> String {
    if raw.trim().is_empty() {
        EMPTY_VALUE.into()
    } else {
        raw.to_owned()
    }
}

/// A length of time in seconds, in the compact form the dashboard uses for
/// every duration: `42s`, `12m`, `1h 12m`.
pub fn format_duration_secs(seconds: f64, locale: &str) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return EMPTY_VALUE.into();
    }
    crate::charts::format_duration_span(seconds.round() as u64, locale)
}

const ACRONYMS: &[&str] = &[
    "ai", "api", "av1", "cpu", "csv", "dns", "gpu", "hdr", "hevc", "hls", "http", "https", "id",
    "io", "ip", "json", "nvenc", "oidc", "ok", "qsv", "sdr", "ssh", "tls", "totp", "url", "vaapi",
    "vpn",
];

/// Machine identifiers read as words: `PENDING_APPROVAL`, `action_approved` and
/// `DirectPlay` become `Pending approval`, `Action approved` and `Direct play`.
/// Text that is not a single identifier (it has spaces or punctuation) is
/// returned unchanged, so prose and names pass through untouched.
pub fn humanize_identifier(raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        || !text.chars().any(|c| c.is_ascii_alphabetic())
    {
        return text.to_owned();
    }
    let mut words: Vec<String> = Vec::new();
    for part in text.split(['_', '-']).filter(|part| !part.is_empty()) {
        let chars: Vec<char> = part.chars().collect();
        let mut word = String::new();
        for (index, &c) in chars.iter().enumerate() {
            let previous_lower = index > 0 && chars[index - 1].is_ascii_lowercase();
            let next_lower = chars.get(index + 1).is_some_and(char::is_ascii_lowercase);
            let previous_upper = index > 0 && chars[index - 1].is_ascii_uppercase();
            if c.is_ascii_uppercase()
                && !word.is_empty()
                && (previous_lower || (previous_upper && next_lower))
            {
                words.push(std::mem::take(&mut word));
            }
            word.push(c.to_ascii_lowercase());
        }
        if !word.is_empty() {
            words.push(word);
        }
    }
    let mut output = String::with_capacity(text.len() + 4);
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            output.push(' ');
        }
        if ACRONYMS.contains(&word.as_str()) {
            output.push_str(&word.to_ascii_uppercase());
        } else if index == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                output.push(first.to_ascii_uppercase());
                output.push_str(chars.as_str());
            }
        } else {
            output.push_str(word);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_storage_units_scale_through_petabytes() {
        for (bytes, expected) in [
            (0.0, "0 B"),
            (512_000_000.0, "512.0 MB"),
            (999_900_000_000.0, "999.9 GB"),
            (1_000_000_000_000.0, "1.0 TB"),
            (999_900_000_000_000.0, "999.9 TB"),
            (1_000_000_000_000_000.0, "1.0 PB"),
        ] {
            assert_eq!(format_decimal_bytes(bytes, "en"), expected);
        }
        assert_eq!(format_decimal_bytes(1.25e15, "fr"), "1,2 Po");
    }

    #[test]
    fn only_machine_timestamps_are_recognised() {
        for raw in [
            "2026-11-28T18:26:21.316Z",
            "2026-11-28T18:26:21Z",
            "2026-11-28 18:26:21",
            "2026-11-28T18:26:21+01:00",
        ] {
            assert!(looks_like_timestamp(raw), "{raw}");
        }
        for raw in [
            "",
            "2026-11-28",
            "1764354381",
            "Approved transcode worker weight update",
            "2026-11-28 at noon, more or less",
            "10.66.66.2/32, fd42:42:42::2/128",
        ] {
            assert!(!looks_like_timestamp(raw), "{raw}");
        }
    }

    #[test]
    fn timestamps_format_and_other_text_passes_through() {
        assert_eq!(
            format_timestamp("2025-07-31T18:38:21.316Z", "en").as_deref(),
            Some("2025-07-31 18:38 UTC")
        );
        assert_eq!(format_timestamp("not a time", "en"), None);
        assert_eq!(
            humanize_value("atlas.example.com", "en"),
            "atlas.example.com"
        );
        assert_eq!(
            humanize_value("2026-11-28 09:05:00", "de"),
            "2026-11-28 09:05 UTC"
        );
        assert_eq!(format_timestamp_ms(f64::NAN, "en"), EMPTY_VALUE);
    }

    #[test]
    fn durations_use_the_largest_sensible_units() {
        for (seconds, expected) in [
            (0.0, "0s"),
            (42.4, "42s"),
            (720.0, "12m"),
            (3600.0, "1h"),
            (4320.0, "1h 12m"),
        ] {
            assert_eq!(format_duration_secs(seconds, "en"), expected);
        }
        assert_eq!(format_duration_secs(4320.0, "fr"), "1h 12min");
        assert_eq!(format_duration_secs(-1.0, "en"), EMPTY_VALUE);
    }

    #[test]
    fn empty_values_get_a_mark() {
        assert_eq!(or_empty_mark("  "), EMPTY_VALUE);
        assert_eq!(or_empty_mark("idle"), "idle");
    }

    #[test]
    fn identifiers_read_as_words_and_prose_is_untouched() {
        for (raw, expected) in [
            ("PENDING_APPROVAL", "Pending approval"),
            ("action_approved", "Action approved"),
            ("ai_action_proposed", "AI action proposed"),
            ("ingress_tls_synced", "Ingress TLS synced"),
            ("DirectPlay", "Direct play"),
            ("PROCESSING", "Processing"),
            ("running", "Running"),
            ("read-only", "Read only"),
            ("ok", "OK"),
            ("HLSSegment", "HLS segment"),
            ("user:2", "user:2"),
            ("Already a sentence.", "Already a sentence."),
            ("4096", "4096"),
            ("", ""),
        ] {
            assert_eq!(humanize_identifier(raw), expected, "{raw}");
        }
    }
}
