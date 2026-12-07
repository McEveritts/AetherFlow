//! Human-readable forms of machine values: timestamps, byte counts and
//! identifiers. Every screen formats through here, so the same value reads the
//! same way wherever it appears.
use crate::charts::{parse_utc_timestamp_str_ms, utc_components_from_ms};

pub use crate::charts::format_bytes_localized as format_bytes;

/// Shown where a value is absent, instead of an empty gap.
pub const EMPTY_VALUE: &str = "—";

/// ECMAScript `Date` time value limit (`±8.64e15` ms around the Unix epoch).
const MAX_JS_DATE_MS: f64 = 8_640_000_000_000_000.0;

fn is_supported_date_ms(timestamp_ms: f64) -> bool {
    timestamp_ms.is_finite() && timestamp_ms.abs() <= MAX_JS_DATE_MS
}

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

/// Like [`format_timestamp`], omitting today's date (`6:26 PM` for stamps on
/// the viewer's current local calendar day; `Nov 28, 6:26 PM` or
/// `Jul 31, 2025, 6:38 PM` for other days).
pub fn format_timestamp_smart(raw: &str, locale: &str) -> Option<String> {
    if !looks_like_timestamp(raw) {
        return None;
    }
    parse_utc_timestamp_str_ms(raw).map(|ms| format_timestamp_smart_ms(ms, locale))
}

/// [`format_timestamp`] for a Unix time in milliseconds.
pub fn format_timestamp_ms(timestamp_ms: f64, locale: &str) -> String {
    format_ms(timestamp_ms, locale, true)
}

/// [`format_timestamp_smart`] for a Unix time in milliseconds against the
/// viewer's current local clock.
pub fn format_timestamp_smart_ms(timestamp_ms: f64, locale: &str) -> String {
    format_timestamp_smart_relative_ms(timestamp_ms, current_unix_ms(), locale)
}

/// Formats `timestamp_ms` as time-only when it falls on `now_ms`'s calendar
/// day in the viewer's time zone (UTC off the browser), and as a full
/// [`format_timestamp_ms`] otherwise.
pub fn format_timestamp_smart_relative_ms(timestamp_ms: f64, now_ms: f64, locale: &str) -> String {
    if !is_supported_date_ms(timestamp_ms) {
        return EMPTY_VALUE.into();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms));
        let now = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms));
        let same_day = is_supported_date_ms(now_ms)
            && date.get_full_year() == now.get_full_year()
            && date.get_month() == now.get_month()
            && date.get_date() == now.get_date();
        let part = if same_day {
            StampPart::Time
        } else {
            StampPart::Whole
        };
        if let Some(text) = localized_stamp(&date, locale, part) {
            return text;
        }
    }
    let _ = locale;
    match (
        utc_components_from_ms(timestamp_ms),
        utc_components_from_ms(now_ms),
    ) {
        (Some((year, month, day, hour, minute, _)), Some((now_year, now_month, now_day, ..)))
            if (year, month, day) == (now_year, now_month, now_day) =>
        {
            format!("{hour:02}:{minute:02} UTC")
        }
        (Some((year, month, day, hour, minute, _)), _) => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
        }
        (None, _) => EMPTY_VALUE.into(),
    }
}

/// [`format_timestamp_ms`] without the time of day: `Nov 28` in the current year,
/// `Jul 31, 2025` otherwise, for places with room for a date only.
pub fn format_date_ms(timestamp_ms: f64, locale: &str) -> String {
    format_ms(timestamp_ms, locale, false)
}

/// The one formatter behind [`format_timestamp_ms`] and [`format_date_ms`]: a short month and
/// the day, the year only outside the current year, and the hour and minute when `with_time`.
/// Outside the browser (host tests) it falls back to ISO-like UTC text.
fn format_ms(timestamp_ms: f64, locale: &str, with_time: bool) -> String {
    if !is_supported_date_ms(timestamp_ms) {
        return EMPTY_VALUE.into();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms));
        let part = if with_time {
            StampPart::Whole
        } else {
            StampPart::Date
        };
        if let Some(text) = localized_stamp(&date, locale, part) {
            return text;
        }
    }
    let _ = locale;
    match utc_components_from_ms(timestamp_ms) {
        Some((year, month, day, hour, minute, _)) if with_time => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
        }
        Some((year, month, day, ..)) => format!("{year:04}-{month:02}-{day:02}"),
        None => EMPTY_VALUE.into(),
    }
}

/// The calendar year of a Unix time in milliseconds, in the viewer's time zone
/// (UTC off the browser): the same year [`format_timestamp_ms`] compares when it
/// decides whether to print one.
pub fn local_year_ms(timestamp_ms: f64) -> Option<i64> {
    if !is_supported_date_ms(timestamp_ms) {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms));
        let year = date.get_full_year();
        if year > 0 {
            return Some(i64::from(year));
        }
    }
    utc_components_from_ms(timestamp_ms).map(|(year, ..)| year)
}

fn current_unix_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as f64)
            .unwrap_or(f64::NAN)
    }
}

/// The viewer's current calendar year ([`local_year_ms`] of now).
pub fn current_local_year() -> Option<i64> {
    local_year_ms(current_unix_ms())
}

/// Which fields a localised stamp shows: the date and the time, or one of them.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum StampPart {
    Whole,
    Date,
    Time,
}

#[cfg(target_arch = "wasm32")]
type StampFormatterKey = (&'static str, StampPart, bool);

#[cfg(target_arch = "wasm32")]
struct StampFormatters {
    /// `Date.getTimezoneOffset()` when `formatters` were built. A formatter
    /// keeps the time zone it was built in, so when the offset changes (the
    /// device moved to another zone, or daylight saving began or ended) they
    /// are all dropped and rebuilt in the current zone. A move between zones
    /// that share today's offset but not their daylight-saving rules (Berlin
    /// to Lagos in December) keeps the old formatters until reload.
    offset: f64,
    formatters: Vec<(StampFormatterKey, js_sys::Function)>,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// The bound `format` of one `Intl.DateTimeFormat` per (language, part,
    /// with year), for the current time-zone offset. `toLocaleString(locale,
    /// options)` builds a new formatter on every call, which is most of a
    /// timestamp cell's cost; these are built once and give the same text (the
    /// same locale and options). At most 6 languages × 5 shapes. Unlike
    /// `toLocaleString`, which gives "Invalid Date", a date the engine cannot
    /// format makes `format` throw, so the caller falls back to the UTC text.
    static STAMP_FORMATTERS: std::cell::RefCell<StampFormatters> = const {
        std::cell::RefCell::new(StampFormatters {
            offset: f64::NAN,
            formatters: Vec::new(),
        })
    };
}

/// `date` in the viewer's language and time zone, with the year only outside
/// the current year. `None` when the engine gives no text.
#[cfg(target_arch = "wasm32")]
fn localized_stamp(date: &js_sys::Date, locale: &str, part: StampPart) -> Option<String> {
    if !date.get_time().is_finite() {
        return None;
    }
    let tag = crate::i18n::bcp47_tag(locale);
    let now = js_sys::Date::new_0();
    let with_year = part != StampPart::Time && date.get_full_year() != now.get_full_year();
    let offset = now.get_timezone_offset();
    let key = (tag, part, with_year);
    let format = STAMP_FORMATTERS.with(|cache| {
        {
            let mut cache = cache.borrow_mut();
            if cache.offset != offset {
                cache.offset = offset;
                cache.formatters.clear();
            }
            if let Some((_, format)) = cache.formatters.iter().find(|(cached, _)| *cached == key) {
                return format.clone();
            }
        }
        let options = js_sys::Object::new();
        let set = |key: &str, value: &str| {
            let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
        };
        if part != StampPart::Time {
            set("month", "short");
            set("day", "numeric");
            if with_year {
                set("year", "numeric");
            }
        }
        if part != StampPart::Date {
            set("hour", "numeric");
            set("minute", "2-digit");
        }
        let locales = js_sys::Array::of1(&tag.into());
        let format = js_sys::Intl::DateTimeFormat::new(&locales, &options).format();
        cache.borrow_mut().formatters.push((key, format.clone()));
        format
    });
    let text = format
        .call1(&wasm_bindgen::JsValue::UNDEFINED, date)
        .ok()?
        .as_string()?;
    let text = keep_meridiem_together(&text);
    (!text.trim().is_empty()).then_some(text)
}

/// Keeps a 12-hour meridiem (`AM`, `PM`, `a.m.`, `p.m.`) attached to the time
/// preceding it so narrow layouts never orphan `AM`/`PM` onto a new line.
#[cfg(any(target_arch = "wasm32", test))]
fn keep_meridiem_together(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if bytes[i] == b' '
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && matches_meridiem_prefix(&text[i + 1..])
        {
            out.push('\u{00A0}');
            i += 1;
        } else {
            let ch = text[i..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[cfg(any(target_arch = "wasm32", test))]
fn matches_meridiem_prefix(tail: &str) -> bool {
    for token in ["a.m.", "p.m.", "am", "pm"] {
        if let Some(prefix) = tail.get(..token.len()) {
            if prefix.eq_ignore_ascii_case(token) {
                let after = &tail[token.len()..];
                if after.chars().next().is_none_or(|c| !c.is_alphanumeric()) {
                    return true;
                }
            }
        }
    }
    false
}

/// [`format_timestamp`] split where the date ends and the time starts, so a
/// narrow layout can stack them. `date + separator + time` is always exactly
/// `format_timestamp(raw, locale)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimestampParts {
    pub date: String,
    pub separator: String,
    pub time: String,
}

/// `shown`, the [`format_timestamp`] text of `raw`, split into
/// [`TimestampParts`]. The caller passes the text it already has, so the whole
/// stamp is not formatted twice. The parts always join to exactly `shown`;
/// `None` when `raw` is not a timestamp, or when `shown` does not start with
/// the locale's own date and end with its own time (the caller then shows the
/// whole string).
pub fn split_formatted_timestamp(raw: &str, shown: &str, locale: &str) -> Option<TimestampParts> {
    if !looks_like_timestamp(raw) {
        return None;
    }
    let ms = parse_utc_timestamp_str_ms(raw)?;
    let (date, time) = timestamp_date_and_time_ms(ms, locale)?;
    split_timestamp(shown, &date, &time)
}

fn split_timestamp(full: &str, date: &str, time: &str) -> Option<TimestampParts> {
    if date.is_empty() || time.is_empty() {
        return None;
    }
    let separator = full.strip_prefix(date)?.strip_suffix(time)?;
    Some(TimestampParts {
        date: date.to_owned(),
        separator: separator.to_owned(),
        time: time.to_owned(),
    })
}

/// The date half and the time half of [`format_timestamp_ms`], each formatted
/// alone with the same options (and the same current-year rule).
fn timestamp_date_and_time_ms(timestamp_ms: f64, locale: &str) -> Option<(String, String)> {
    if !is_supported_date_ms(timestamp_ms) {
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(timestamp_ms));
        if let (Some(day), Some(time)) = (
            localized_stamp(&date, locale, StampPart::Date),
            localized_stamp(&date, locale, StampPart::Time),
        ) {
            return Some((day, time));
        }
    }
    let _ = locale;
    utc_components_from_ms(timestamp_ms).map(|(year, month, day, hour, minute, _)| {
        (
            format!("{year:04}-{month:02}-{day:02}"),
            format!("{hour:02}:{minute:02} UTC"),
        )
    })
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
    fn timestamps_split_into_date_separator_and_time() {
        let parts = |full: &str, date: &str, time: &str| {
            split_timestamp(full, date, time).map(|parts| parts.separator)
        };
        assert_eq!(
            parts("Dec 4, 9:44 AM", "Dec 4", "9:44 AM").as_deref(),
            Some(", ")
        );
        assert_eq!(
            parts("12月4日 09:44", "12月4日", "09:44").as_deref(),
            Some(" ")
        );
        assert_eq!(
            parts("4 déc. à 09:44", "4 déc.", "09:44").as_deref(),
            Some(" à ")
        );
        assert_eq!(parts("9:44 AM Dec 4", "Dec 4", "9:44 AM"), None);
        assert_eq!(parts("Dec 4, 9:44 AM", "", "9:44 AM"), None);
        assert_eq!(parts("Dec 4, 9:44 AM", "Dec 4", ""), None);

        for raw in ["2026-11-28T18:26:21Z", "2025-07-31 18:38:21"] {
            for locale in ["en", "de", "zh"] {
                let whole = format_timestamp(raw, locale).expect("timestamp");
                let split = split_formatted_timestamp(raw, &whole, locale).expect("parts");
                assert_eq!(
                    format!("{}{}{}", split.date, split.separator, split.time),
                    whole,
                    "{raw} {locale}"
                );
            }
        }
        assert_eq!(
            split_formatted_timestamp("2026-11-28T18:26:21Z", "2026-11-28 18:26 UTC", "en"),
            Some(TimestampParts {
                date: "2026-11-28".into(),
                separator: " ".into(),
                time: "18:26 UTC".into(),
            })
        );
        assert_eq!(
            split_formatted_timestamp("not a time", "not a time", "en"),
            None
        );
        assert_eq!(
            split_formatted_timestamp("2026-11-28", "2026-11-28", "en"),
            None
        );
        // Text that is not the stamp's own formatted form never splits.
        assert_eq!(
            split_formatted_timestamp("2026-11-28T18:26:21Z", "Nov 28 18:26 UTC", "en"),
            None
        );
    }

    #[test]
    fn dates_drop_the_time_of_day() {
        assert_eq!(format_date_ms(1_753_987_101_316.0, "en"), "2025-07-31");
        assert_eq!(format_date_ms(0.0, "de"), "1970-01-01");
        assert_eq!(format_date_ms(f64::NAN, "en"), EMPTY_VALUE);
        assert_eq!(format_date_ms(f64::INFINITY, "en"), EMPTY_VALUE);
        assert_eq!(format_date_ms(MAX_JS_DATE_MS + 1.0, "en"), EMPTY_VALUE);
        assert_eq!(format_date_ms(-(MAX_JS_DATE_MS + 1.0), "en"), EMPTY_VALUE);
        assert_eq!(format_date_ms(1e20, "en"), EMPTY_VALUE);
        assert_eq!(
            format_timestamp_ms(MAX_JS_DATE_MS + 1.0, "en"),
            EMPTY_VALUE
        );
        assert_eq!(
            format_timestamp_ms(-(MAX_JS_DATE_MS + 1.0), "en"),
            EMPTY_VALUE
        );
        assert_eq!(format_timestamp_ms(1e20, "en"), EMPTY_VALUE);
        assert_eq!(local_year_ms(MAX_JS_DATE_MS + 1.0), None);
        // One helper behind both: the timestamp is the date plus the time of day.
        let ms = 1_753_987_101_316.0;
        assert_eq!(format_timestamp_ms(ms, "en"), "2025-07-31 18:38 UTC");
        assert!(format_timestamp_ms(ms, "en").starts_with(&format_date_ms(ms, "en")));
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
        assert_eq!(format_duration_secs(4320.0, "fr"), "1\u{a0}h 12\u{a0}min");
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

    #[test]
    fn date_only_format_drops_time_and_local_year_helpers_follow_timestamp() {
        // On `wasm32`, `format_date_ms` omits the year when the timestamp is in the current local
        // year; the non-wasm host fallback always formats `YYYY-MM-DD`.
        let ms = parse_utc_timestamp_str_ms("2025-12-28T22:47:00Z").expect("parses");
        assert_eq!(format_date_ms(ms, "en"), "2025-12-28");
        assert_eq!(format_date_ms(f64::NAN, "en"), EMPTY_VALUE);
        assert_eq!(local_year_ms(ms), Some(2025));
        assert_eq!(local_year_ms(f64::INFINITY), None);
        assert!(current_local_year().is_some_and(|year| year >= 2026));
        // The shared full form is unchanged by the new helpers.
        assert_eq!(format_timestamp_ms(ms, "en"), "2025-12-28 22:47 UTC");
    }

    #[test]
    fn smart_timestamps_omit_same_day_date_and_keep_other_days() {
        let now_ms = parse_utc_timestamp_str_ms("2026-12-04T18:30:00Z").expect("parses");
        let same_day = parse_utc_timestamp_str_ms("2026-12-04T15:25:00Z").expect("parses");
        let prior_day = parse_utc_timestamp_str_ms("2026-12-03T15:25:00Z").expect("parses");
        let prior_year = parse_utc_timestamp_str_ms("2025-12-04T15:25:00Z").expect("parses");
        assert_eq!(
            format_timestamp_smart_relative_ms(same_day, now_ms, "en"),
            "15:25 UTC"
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(prior_day, now_ms, "en"),
            "2026-12-03 15:25 UTC"
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(prior_year, now_ms, "en"),
            "2025-12-04 15:25 UTC"
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(f64::NAN, now_ms, "en"),
            EMPTY_VALUE
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(MAX_JS_DATE_MS + 1.0, now_ms, "en"),
            EMPTY_VALUE
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(-(MAX_JS_DATE_MS + 1.0), now_ms, "en"),
            EMPTY_VALUE
        );
        assert_eq!(
            format_timestamp_smart_relative_ms(same_day, MAX_JS_DATE_MS + 1.0, "en"),
            "2026-12-04 15:25 UTC"
        );
        assert_eq!(format_timestamp_smart("not-a-timestamp", "en"), None);
    }

    #[test]
    fn meridiem_stays_attached_to_preceding_digit() {
        assert_eq!(
            keep_meridiem_together("Dec 7, 9:30 AM"),
            "Dec 7, 9:30\u{00A0}AM"
        );
        assert_eq!(keep_meridiem_together("2:05 PM"), "2:05\u{00A0}PM");
        assert_eq!(
            keep_meridiem_together("11:45 a.m. UTC"),
            "11:45\u{00A0}a.m. UTC"
        );
        assert_eq!(
            keep_meridiem_together("12 apples at 3 pm"),
            "12 apples at 3\u{00A0}pm"
        );
        assert_eq!(keep_meridiem_together("18:30 UTC"), "18:30 UTC");
        assert_eq!(
            keep_meridiem_together("3 déc. 2026, 10:00"),
            "3 déc. 2026, 10:00"
        );
        assert_eq!(
            keep_meridiem_together("3 févr. 2026, 10:00"),
            "3 févr. 2026, 10:00"
        );
        assert_eq!(keep_meridiem_together("2026 à 10:00"), "2026 à 10:00");
    }
}
