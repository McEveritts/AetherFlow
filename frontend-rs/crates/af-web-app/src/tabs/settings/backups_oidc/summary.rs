//! Pure formatting for the Backups & restore page: relative times, summary tiles,
//! the schedule window and the restore guidance. Every function takes the clock
//! as an argument so it can be tested natively.
use crate::state::AppContext;
use crate::tabs::l10n::{fmt_bytes, fmt_time, tt, tt_with};
use af_web_core::charts::parse_utc_timestamp_str_ms;
use af_web_core::format::EMPTY_VALUE;
use serde_json::Value;

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const DAY_MS: f64 = 24.0 * HOUR_MS;

/// Milliseconds since the Unix epoch in the browser; zero in native tests, which
/// always pass their own clock.
pub(super) fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0.0
    }
}

/// How long ago something happened. A timestamp slightly in the future (clock
/// skew between host and browser) reads as "just now".
pub(super) fn elapsed_parts(then_ms: f64, now_ms: f64) -> (&'static str, u64) {
    let span = now_ms - then_ms;
    if span < MINUTE_MS {
        ("SettingsBackups.justNow", 0)
    } else if span < HOUR_MS {
        ("SettingsBackups.minutesAgo", (span / MINUTE_MS) as u64)
    } else if span < DAY_MS {
        ("SettingsBackups.hoursAgo", (span / HOUR_MS) as u64)
    } else {
        ("SettingsBackups.daysAgo", (span / DAY_MS) as u64)
    }
}

/// How long until something is due. A time that has passed reads as "due now".
pub(super) fn until_parts(then_ms: f64, now_ms: f64) -> (&'static str, u64) {
    let span = then_ms - now_ms;
    if span < MINUTE_MS {
        ("SettingsBackups.dueNow", 0)
    } else if span < HOUR_MS {
        ("SettingsBackups.inMinutes", (span / MINUTE_MS) as u64)
    } else if span < DAY_MS {
        ("SettingsBackups.inHours", (span / HOUR_MS) as u64)
    } else {
        ("SettingsBackups.inDays", (span / DAY_MS) as u64)
    }
}

fn relative(context: AppContext, (key, count): (&'static str, u64)) -> String {
    tt_with(context, key, &[("count", &count.to_string())])
}

pub(super) fn elapsed_label(context: AppContext, raw: &str, now_ms: f64) -> String {
    match parse_utc_timestamp_str_ms(raw) {
        Some(then) => relative(context, elapsed_parts(then, now_ms)),
        None => EMPTY_VALUE.into(),
    }
}

pub(super) fn until_label(context: AppContext, raw: &str, now_ms: f64) -> String {
    match parse_utc_timestamp_str_ms(raw) {
        Some(then) => relative(context, until_parts(then, now_ms)),
        None => EMPTY_VALUE.into(),
    }
}

/// The absolute time, or nothing at all when there is no timestamp.
pub(super) fn optional_time(context: AppContext, value: &Value) -> String {
    value
        .as_str()
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| fmt_time(context, raw))
        .unwrap_or_default()
}

/// Manifests newest first. Entries without a readable timestamp go last.
pub(super) fn newest_first(mut rows: Vec<Value>) -> Vec<Value> {
    let key = |row: &Value| {
        (
            row["timestamp"]
                .as_str()
                .and_then(parse_utc_timestamp_str_ms)
                .unwrap_or(0.0),
            row["filename"].as_str().unwrap_or_default().to_string(),
        )
    };
    rows.sort_by(|a, b| {
        let (a_time, a_name) = key(a);
        let (b_time, b_name) = key(b);
        b_time.total_cmp(&a_time).then_with(|| b_name.cmp(&a_name))
    });
    rows
}

/// The first twelve characters of a checksum, enough to compare by eye.
pub(super) fn short_checksum(checksum: &str) -> String {
    if checksum.chars().count() <= 12 {
        checksum.to_string()
    } else {
        format!("{}…", checksum.chars().take(12).collect::<String>())
    }
}

/// The two lines of a row's "Created" cell. An upload's creation time is not
/// known, so it shows when it was imported instead. `absolute` formats a
/// timestamp in the browser's locale.
pub(super) fn created_lines(
    context: AppContext,
    row: &Value,
    now_ms: f64,
    absolute: impl Fn(&str) -> String,
) -> (String, String) {
    match row["imported_at"].as_str() {
        Some(imported) => (
            tt_with(
                context,
                "SettingsBackups.importedAt",
                &[("time", &absolute(imported))],
            ),
            tt(context, "SettingsBackups.createdUnknown"),
        ),
        None => {
            let created = row["timestamp"].as_str().unwrap_or_default();
            (elapsed_label(context, created, now_ms), absolute(created))
        }
    }
}

/// `DELETE` for a backup, bound to the checksum the administrator was shown so
/// that a file replaced in the meantime is kept. Both parts arrive URL-encoded.
pub(super) fn delete_path(encoded_filename: &str, encoded_checksum: &str) -> String {
    let mut path = format!("/api/v1/admin/backup/{encoded_filename}");
    if !encoded_checksum.is_empty() {
        path.push_str("?checksum=");
        path.push_str(encoded_checksum);
    }
    path
}

pub(super) fn last_backup_value(context: AppContext, overview: &Value, now_ms: f64) -> String {
    if !overview.is_object() {
        return EMPTY_VALUE.into();
    }
    match overview["latest"]["timestamp"].as_str() {
        Some(raw) => elapsed_label(context, raw, now_ms),
        // Imported files are listed but are not backups of this server.
        None if overview["totals"]["count"].as_u64() > Some(0) => {
            tt(context, "SettingsBackups.noneMadeHere")
        }
        None => tt(context, "SettingsBackups.never"),
    }
}

pub(super) fn kept_value(context: AppContext, overview: &Value) -> String {
    match (
        overview["totals"]["count"].as_u64(),
        overview["retention"]["maxBackups"].as_u64(),
    ) {
        (Some(count), Some(max)) => tt_with(
            context,
            "SettingsBackups.keptValue",
            &[("count", &count.to_string()), ("max", &max.to_string())],
        ),
        _ => EMPTY_VALUE.into(),
    }
}

pub(super) fn skipped_count(overview: &Value) -> u64 {
    overview["skipped"].as_u64().unwrap_or(0)
}

pub(super) fn skipped_hint(context: AppContext, overview: &Value) -> String {
    match skipped_count(overview) {
        count if count > 0 => tt_with(
            context,
            "SettingsBackups.skippedHint",
            &[("count", &count.to_string())],
        ),
        _ => String::new(),
    }
}

pub(super) fn total_size_value(context: AppContext, overview: &Value) -> String {
    match overview["totals"]["bytes"].as_f64() {
        Some(bytes) => fmt_bytes(context, bytes),
        None => EMPTY_VALUE.into(),
    }
}

/// `schedule` is the `/admin/ai/backup/optimal-window` document.
pub(super) fn next_run_value(context: AppContext, schedule: &Value, now_ms: f64) -> String {
    match schedule["mode"].as_str() {
        Some("smart") => until_label(
            context,
            schedule["next_backup_at"].as_str().unwrap_or_default(),
            now_ms,
        ),
        Some("manual") => tt(context, "SettingsBackups.notScheduled"),
        _ => EMPTY_VALUE.into(),
    }
}

pub(super) fn next_run_hint(context: AppContext, schedule: &Value) -> String {
    match schedule["mode"].as_str() {
        Some("smart") => optional_time(context, &schedule["next_backup_at"]),
        Some("manual") => tt(context, "SettingsBackups.manualMode"),
        _ => String::new(),
    }
}

/// One labelled value of the schedule footer. The label and its punctuation come
/// from a translated "Label: {value}" sentence, so every locale keeps its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fact {
    pub(super) label: String,
    /// The colon and spacing between label and value, read but not shown.
    pub(super) separator: String,
    pub(super) value: String,
}

/// Stands in for the value while a sentence is split into a [`Fact`].
const VALUE_MARK: &str = "\u{1}";

/// Splits a translated sentence whose `name` placeholder was filled with
/// [`VALUE_MARK`]. A sentence without the mark stays whole in the value.
fn split_fact(sentence: &str, value: &str) -> Fact {
    let Some((before, after)) = sentence.split_once(VALUE_MARK) else {
        return Fact {
            label: String::new(),
            separator: String::new(),
            value: sentence.to_string(),
        };
    };
    let label = before
        .trim_end()
        .trim_end_matches([':', '\u{ff1a}'])
        .trim_end();
    Fact {
        label: label.to_string(),
        separator: before[label.len()..].to_string(),
        value: format!("{value}{after}"),
    }
}

pub(super) fn fact(context: AppContext, key: &str, name: &str, value: &str) -> Fact {
    split_fact(&tt_with(context, key, &[(name, VALUE_MARK)]), value)
}

/// What the scheduler measured: the quietest hour, how sure it is and how many
/// samples it used.
pub(super) fn window_facts(context: AppContext, schedule: &Value) -> Vec<Fact> {
    let window = &schedule["optimal_window"];
    let mut facts = Vec::new();
    if let Some(hour) = window["optimal_hour"]
        .as_u64()
        .or_else(|| window["hour"].as_u64())
        .filter(|hour| *hour < 24)
    {
        facts.push(fact(
            context,
            "SettingsBackups.window",
            "window",
            &format!("{hour:02}:00 UTC"),
        ));
    }
    if let Some(confidence) = window["confidence"]
        .as_f64()
        .filter(|value| (0.0..=1.0).contains(value))
    {
        facts.push(fact(
            context,
            "SettingsBackups.confidence",
            "percent",
            &format!("{:.0}", confidence * 100.0),
        ));
    }
    if let Some(samples) = window["sample_count"].as_u64() {
        facts.push(fact(
            context,
            "SettingsBackups.samples",
            "count",
            &samples.to_string(),
        ));
    }
    facts
}

/// Why the scheduler chose that hour, as a sentence of its own.
pub(super) fn window_reason(context: AppContext, schedule: &Value) -> Option<String> {
    schedule["optimal_window"]["reason"]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(|reason| tt(context, reason))
}

pub(super) fn retention_text(context: AppContext, overview: &Value) -> String {
    match (
        overview["retention"]["maxBackups"].as_u64(),
        overview["retention"]["maxAgeDays"].as_u64(),
    ) {
        (Some(max), Some(days)) => tt_with(
            context,
            "SettingsBackups.retention",
            &[("max", &max.to_string()), ("days", &days.to_string())],
        ),
        _ => EMPTY_VALUE.into(),
    }
}

/// The translation of a restore step the server describes. An unknown step keeps
/// the server's own description.
pub(super) fn restore_step_key(id: &str) -> Option<&'static str> {
    match id {
        "verify" => Some("SettingsBackups.stepVerify"),
        "preflight" => Some("SettingsBackups.stepPreflight"),
        "restore" => Some("SettingsBackups.stepRestore"),
        "health" => Some("SettingsBackups.stepHealth"),
        "recover" => Some("SettingsBackups.stepRecover"),
        _ => None,
    }
}

/// The translation of a refusal from `DELETE /admin/backup/:filename`.
pub(super) fn delete_error_key(code: Option<&str>) -> Option<&'static str> {
    match code {
        Some("LAST_BACKUP") => Some("SettingsBackups.errorLastBackup"),
        Some("INTEGRITY_ERROR") => Some("SettingsBackups.errorIntegrity"),
        Some("BUSY") => Some("SettingsBackups.errorBusy"),
        Some("NOT_FOUND") => Some("SettingsBackups.errorNotFound"),
        Some("BACKUP_CHANGED") => Some("SettingsBackups.errorChanged"),
        _ => None,
    }
}
