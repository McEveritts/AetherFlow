//! Worker rollups and charts for observed and imported history.
use super::common::*;
use super::history::HistoryQuery;
use super::types::*;
use crate::state::{app, use_api_when, worker_pool, PeerArea};
use crate::tabs::l10n::{tt, tt_with, Section};
use af_web_core::charts::{ChartTimeFormat, ChartValueFormat, Point};
use af_web_core::worker::{StreamingSample, WorkerRequest, WorkerResponse};
use af_web_ui::{AreaChart, LineChart};
use leptos::prelude::*;
use serde_json::Value;
use std::collections::BTreeMap;
use wasm_bindgen_futures::spawn_local;

// A display name is never a user, item or library identity. If the backend
// cannot supply the full scoped identity, present the totals without a link.
fn cohort_patch(kind: &str, row: &Value) -> Option<BTreeMap<String, String>> {
    let mut patch = BTreeMap::new();
    match kind {
        "users" | "items" | "libraries" => {
            for (source, target) in [
                ("provider", "provider"),
                ("serverId", "serverId"),
                (
                    match kind {
                        "users" => "userId",
                        "items" => "itemId",
                        _ => "libraryId",
                    },
                    match kind {
                        "users" => "userId",
                        "items" => "itemId",
                        _ => "libraryId",
                    },
                ),
            ] {
                let value = row[source].as_str()?.trim();
                if value.is_empty() || value == "all" {
                    return None;
                }
                patch.insert(target.to_string(), value.to_string());
            }
        }
        "clients" => {
            // The API groups client/device names together, including the
            // explicit Unknown bucket, and filters both names case-insensitively.
            for (source, target) in [("clientName", "client"), ("deviceName", "device")] {
                let value = row[source]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Unknown");
                patch.insert(target.into(), value.trim().into());
            }
        }
        "genres" => {
            let value = row["genre"].as_str()?.trim();
            if value.is_empty() {
                return None;
            }
            patch.insert("genre".into(), value.into());
        }
        _ => return None,
    }
    // Some servers report a scope for client/genre rows. Retain the current
    // scope when they are aggregated across servers, as in the Rust API.
    if matches!(kind, "clients" | "genres") {
        if let (Some(provider), Some(server)) = (row["provider"].as_str(), row["serverId"].as_str())
        {
            if !provider.trim().is_empty() && provider != "all" && !server.trim().is_empty() {
                patch.insert("provider".into(), provider.trim().into());
                patch.insert("serverId".into(), server.trim().into());
            }
        }
    }
    Some(patch)
}

fn client_filter_key(row: &Value) -> (String, String) {
    let part = |key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_ascii_lowercase()
    };
    (part("clientName"), part("deviceName"))
}

#[cfg(test)]
mod cohort_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scoped_ids_are_required_and_duplicate_names_do_not_collide() {
        for (kind, id_key) in [
            ("users", "userId"),
            ("items", "itemId"),
            ("libraries", "libraryId"),
        ] {
            let mut first = json!({"provider":"jellyfin", "serverId":"server-a", "userName":"Same", "itemName":"Same", "libraryName":"Same"});
            first[id_key] = json!("id-a");
            let mut second = first.clone();
            second["serverId"] = json!("server-b");
            let a = cohort_patch(kind, &first).unwrap();
            let b = cohort_patch(kind, &second).unwrap();
            assert_ne!(a, b);
            assert_eq!(a[id_key], "id-a");
            first["serverId"] = json!("");
            assert!(cohort_patch(kind, &first).is_none());
            first["serverId"] = json!("server-a");
            first[id_key] = Value::Null;
            assert!(cohort_patch(kind, &first).is_none());
        }
    }

    #[test]
    fn aggregated_client_and_genre_filters_preserve_existing_scope() {
        let client =
            cohort_patch("clients", &json!({"clientName":"Web", "deviceName":null})).unwrap();
        assert_eq!(client["client"], "Web");
        assert_eq!(client["device"], "Unknown");
        assert!(!client.contains_key("serverId"));
        assert_eq!(
            client_filter_key(&json!({"clientName":"WEB", "deviceName":null})),
            client_filter_key(&json!({"clientName":"web", "deviceName":"Unknown"}))
        );
        let genre = cohort_patch("genres", &json!({"genre":"Drama"})).unwrap();
        assert_eq!(genre["genre"], "Drama");
        assert!(!genre.contains_key("provider"));
    }
}

#[component]
fn CohortGroup(
    kind: &'static str,
    title: &'static str,
    report: crate::state::ApiResource,
    query: RwSignal<HistoryQuery>,
) -> impl IntoView {
    let context = app();
    view! {
        <section class="space-y-2 min-w-0" aria-label=move || tt(context, title)>
            <h5 class="af-caps">{move || tt(context, title)}</h5>
            <div class="max-h-80 overflow-auto">
                {move || {
                    let rows = report.data.with(|data| data[kind].as_array().cloned().unwrap_or_default());
                    let mut client_counts = BTreeMap::new();
                    if kind == "clients" {
                        for row in &rows { *client_counts.entry(client_filter_key(row)).or_insert(0usize) += 1; }
                    }
                    rows.into_iter().map(|row| {
                    let label = match kind {
                        "users" => text(&row, "userName"), "items" => text(&row, "itemName"),
                        "libraries" => text(&row, "libraryName"), "genres" => text(&row, "genre"),
                        _ => {
                            let client = row["clientName"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or("Unknown");
                            let device = row["deviceName"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or("Unknown");
                            format!("{} · {}", tt(context, client), tt(context, device))
                        },
                    };
                    let id = match kind { "users" => text(&row, "userId"), "items" => text(&row, "itemId"), "libraries" => text(&row, "libraryId"), _ => String::new() };
                    let identity = [text(&row, "provider"), text(&row, "serverId"), id].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                    let count = text(&row, "playCount");
                    let seconds = row["watchTimeSecs"].as_f64();
                    // Client filters are case-insensitive even when source
                    // grouping distinguished case. Never select a row if
                    // that filter would silently include a different group.
                    let patch = if kind == "clients" && client_counts.get(&client_filter_key(&row)).copied().unwrap_or(0) > 1 {
                        None
                    } else { cohort_patch(kind, &row) };
                    let disabled = patch.is_none();
                    view! {
                        <button type="button" class="af-option w-full text-left px-3 py-2 break-words disabled:cursor-not-allowed" disabled=disabled
                            on:click=move |_| if let Some(patch) = patch.clone() {
                                query.update(|query| {
                                    for (key, value) in patch { query.fields.insert(key, value); }
                                    query.reset();
                                });
                            }>
                            <span class="block font-semibold">{if label.trim().is_empty() { tt(context, "Unrecorded") } else { label }}</span>
                            {(!identity.is_empty()).then(|| view! { <span class="block text-xs text-slate-400">{identity}</span> })}
                            <span class="block text-xs text-slate-400">{move || tt_with(context, "{count} plays · {duration}", &[("count", &count), ("duration", &duration(&crate::tabs::l10n::locale(context), seconds))])}</span>
                            {disabled.then(|| view! { <span class="block text-xs text-amber-300">{move || tt(context, "Identity unavailable for filtering")}</span> })}
                        </button>
                    }
                    }).collect_view()
                }}
            </div>
        </section>
    }
}

#[component]
pub(super) fn HistoryAnalytics(
    query: RwSignal<HistoryQuery>,
    committed_query: HistoryQuery,
    snapshot: String,
    on_conflict: Callback<()>,
) -> impl IntoView {
    let context = app();
    // Both endpoints use the immutable query/snapshot pair from the history
    // response; `query` stays live only for applying a cohort filter.
    let params = committed_query.params(Some(&snapshot), false);
    let patterns_path = format!("/api/v1/auth/streaming/patterns?{params}");
    let drilldown_path = format!("/api/v1/auth/streaming/drilldown?{params}");
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let patterns = use_api_when(
        can_read_services,
        Signal::derive(move || patterns_path.clone()),
    );
    let drilldown = use_api_when(
        can_read_services,
        Signal::derive(move || drilldown_path.clone()),
    );
    Effect::new(move |_| {
        if patterns
            .error
            .with(|e| e.as_ref().is_some_and(|e| e.status == 409))
            || drilldown
                .error
                .with(|e| e.as_ref().is_some_and(|e| e.status == 409))
        {
            on_conflict.run(());
        }
    });
    let bucket_ms = RwSignal::new(86_400_000i64);
    let plays = RwSignal::new(Vec::<Point>::new());
    let hours = RwSignal::new(Vec::<Point>::new());
    let peaks = RwSignal::new(Vec::<Point>::new());
    let generation = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let session_epoch = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        let report = patterns.data.get();
        let bucket_ms = bucket_ms.get();
        generation.update(|n| *n += 1);
        let ticket = generation.get_untracked();
        if report.is_null() {
            plays.set(vec![]);
            hours.set(vec![]);
            peaks.set(vec![]);
            busy.set(false);
            error.set(None);
            return;
        }
        let mut samples = vec![];
        if let Some(rows) = report["activity"]["timeseries"].as_array() {
            for row in rows {
                let Some(timestamp_ms) = timestamp(&text(row, "bucketStart")) else {
                    continue;
                };
                let mut values = BTreeMap::new();
                if let Some(value) = row["playCount"].as_f64() {
                    values.insert("plays".into(), value);
                }
                if let Some(value) = row["watchTimeSecs"].as_f64() {
                    values.insert("hours".into(), value / 3600.0);
                }
                samples.push(StreamingSample {
                    timestamp_ms,
                    values,
                });
            }
        }
        if let Some(rows) = report["concurrency"]["buckets"].as_array() {
            for row in rows {
                if !matches!(row["status"].as_str(), Some("available" | "no_activity")) {
                    continue;
                }
                if let (Some(timestamp_ms), Some(peak)) = (
                    timestamp(&text(row, "bucketStart")),
                    row["peakConcurrency"].as_f64(),
                ) {
                    samples.push(StreamingSample {
                        timestamp_ms,
                        values: BTreeMap::from([("peak".into(), peak)]),
                    });
                }
            }
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let response = worker_pool()
                .execute(WorkerRequest::AggregateStreaming { samples, bucket_ms })
                .await;
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
            {
                return;
            }
            match response {
                WorkerResponse::Aggregated { buckets } => {
                    plays.set(
                        buckets
                            .iter()
                            .filter_map(|b| {
                                b.values.get("plays").map(|v| Point {
                                    x: b.timestamp_ms as f64,
                                    y: v.sum,
                                })
                            })
                            .collect(),
                    );
                    hours.set(
                        buckets
                            .iter()
                            .filter_map(|b| {
                                b.values.get("hours").map(|v| Point {
                                    x: b.timestamp_ms as f64,
                                    y: v.sum,
                                })
                            })
                            .collect(),
                    );
                    peaks.set(
                        buckets
                            .iter()
                            .filter_map(|b| {
                                b.values.get("peak").map(|v| Point {
                                    x: b.timestamp_ms as f64,
                                    y: v.max,
                                })
                            })
                            .collect(),
                    );
                }
                WorkerResponse::Error { message } => error.set(Some(message)),
                _ => error.set(Some("Unexpected analytics worker response".into())),
            }
            busy.set(false);
        });
    });
    view! {
        <div class="space-y-3 border-t border-[var(--af-border-hairline)] pt-4">
            <div class="flex flex-wrap justify-between gap-3">
                <h3 class="font-semibold">
                    {move || tt(
                        context,
                        "Worker-accelerated analytics · complete filtered snapshot",
                    )}
                </h3>
                <label class="text-xs text-slate-400">
                    {move || tt(context, "Rollup ")}
                    <select
                        class="af-input"
                        prop:value=move || bucket_ms.get().to_string()
                        on:change=move |e| {
                            if let Ok(value) = event_target_value(&e).parse() {
                                bucket_ms.set(value);
                            }
                        }
                    >
                        <option value="3600000">{move || tt(context, "Hourly")}</option>
                        <option value="86400000">{move || tt(context, "Daily")}</option>
                        <option value="604800000">{move || tt(context, "Weekly")}</option>
                    </select>
                </label>
            </div>
            {move || {
                patterns
                    .error
                    .get()
                    .map(|e| {
                        view! {
                            <p role="alert" class="text-rose-300">
                                {move || tt(context, &e.message)}
                            </p>
                        }
                    })
            }}
            {move || {
                error
                    .get()
                    .map(|e| {
                        view! {
                            <p role="alert" class="text-rose-300">
                                {move || tt(context, &e)}
                            </p>
                        }
                    })
            }}
            <Show when=move || patterns.loading.get() || busy.get()>
                <p role="status" class="text-sm text-slate-400">
                    {move || tt(context, "Aggregating canonical evidence…")}
                </p>
            </Show>
            <div class="grid lg:grid-cols-3 gap-x-8 gap-y-6">
                <div>
                    <h4 class="af-caps mb-2">{move || tt(context, "Confirmed plays")}</h4>
                    <AreaChart points=plays label="Confirmed plays per time bucket" />
                </div>
                <div>
                    <h4 class="af-caps mb-2">{move || tt(context, "Watch duration (hours)")}</h4>
                    <AreaChart points=hours label="Confirmed watch hours per time bucket" />
                </div>
                <div>
                    <h4 class="af-caps mb-2">{move || tt(context, "Peak concurrent streams")}</h4>
                    <LineChart points=peaks label="Sampled peak concurrency per time bucket" />
                </div>
            </div>
            <p class="text-xs text-slate-400">
                {move || tt(
                    context,
                    "UTC rollups use sums for plays and watch hours, and maximum observed concurrency. Unrecorded sampling intervals are omitted, not treated as zero. Hourly rollups cannot subdivide coarser source buckets.",
                )}
            </p>
            <details>
                <summary class="af-disclosure">
                    {move || tt(context, "Concurrency coverage and retention limits")}
                </summary>
                <pre class="af-code p-3 mt-2 text-xs whitespace-pre-wrap break-all max-h-64 overflow-auto">
                    {move || {
                        patterns
                            .data
                            .with(|d| {
                                serde_json::to_string_pretty(&d["concurrency"]).unwrap_or_default()
                            })
                    }}
                </pre>
            </details>
            <section class="border-t border-[var(--af-border-hairline)] pt-4 space-y-4" aria-label=move || tt(context, "Cohort drilldowns")>
                <h4 class="font-semibold">{move || tt(context, "Cohort drilldowns")}</h4>
                {move || drilldown.error.get().map(|error| view! { <p role="alert" class="text-rose-300">{move || tt(context, &error.message)}</p> })}
                <Show when=move || drilldown.loading.get()><p role="status">{move || tt(context, "Loading cohort report…")}</p></Show>
                <Show when=move || !drilldown.loading.get() && drilldown.error.with(Option::is_none) && drilldown.data.with(|d| d.is_object())>
                    <p class="text-sm text-slate-400">{move || drilldown.data.with(|d| tt_with(context, "{plays} distinct plays · {users} users · {items} items", &[("plays", &text(d, "cohortDistinctPlays")), ("users", &text(d, "cohortDistinctUsers")), ("items", &text(d, "cohortDistinctItems"))]))}</p>
                    <p class="text-xs text-slate-400">{move || tt(context, "Library and genre labels may overlap; their play counts can exceed the cohort total.")}</p>
                    <div class="grid sm:grid-cols-2 xl:grid-cols-3 gap-x-8 gap-y-6">
                        <CohortGroup kind="users" title="Viewers" report=drilldown query />
                        <CohortGroup kind="clients" title="Clients and devices" report=drilldown query />
                        <CohortGroup kind="items" title="Media items" report=drilldown query />
                        <CohortGroup kind="libraries" title="Libraries" report=drilldown query />
                        <CohortGroup kind="genres" title="Genres" report=drilldown query />
                    </div>
                </Show>
            </section>
        </div>
    }
}

pub(super) fn stream_type_fill_class(bg_class: &str) -> &'static str {
    match bg_class {
        "bg-emerald-400" => "fill-emerald-400",
        "bg-cyan-400" => "fill-cyan-400",
        "bg-amber-400" => "fill-amber-400",
        _ => "fill-slate-400",
    }
}

pub(super) fn stream_type_bar_segments(
    rows: &[(&'static str, i64, f64, &'static str)],
) -> Vec<(&'static str, f64, f64, &'static str)> {
    let mut cursor = 0.0_f64;
    let mut segments = Vec::new();
    for &(label, _count, pct, bg_class) in rows {
        if cursor >= 100.0 {
            break;
        }
        let clamped = if pct.is_finite() { pct.max(0.0) } else { 0.0 };
        let width = clamped.min(100.0 - cursor);
        if width > 0.0 {
            segments.push((label, cursor, width, stream_type_fill_class(bg_class)));
            cursor += width;
        }
    }
    segments
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BreakdownNormalizer {
    #[default]
    Plain,
    Resolution,
    Codec,
    VideoCodec,
    HwAccel,
}

pub(super) fn hw_accel_breakdown_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return "Unknown".to_string();
    }
    match hw_accel_display("Transcode", trimmed, None) {
        HwDisplay::AudioOnly => "Audio only".to_string(),
        HwDisplay::Software => "Software".to_string(),
        HwDisplay::Hardware(engine) => engine,
        HwDisplay::None => "Unknown".to_string(),
    }
}

pub(super) fn video_codec_breakdown_subtitle_total(raw_rows: &[BreakdownEntry]) -> Option<i64> {
    let mut excluded_audio = false;
    let mut video_total = 0i64;
    for row in raw_rows {
        if is_audio_only_codec(&row.label) {
            excluded_audio = true;
        } else {
            video_total = video_total.saturating_add(row.count.max(0));
        }
    }
    (excluded_audio && video_total > 0).then_some(video_total)
}

pub(super) fn prepare_breakdown_rows(
    rows: Vec<BreakdownEntry>,
    normalizer: BreakdownNormalizer,
) -> Vec<BreakdownEntry> {
    let mut merged: BTreeMap<String, BreakdownEntry> = BTreeMap::new();
    let mut excluded_any = false;
    for row in rows {
        let label = match normalizer {
            BreakdownNormalizer::Plain => {
                let trimmed = row.label.trim();
                if trimmed.is_empty() {
                    "Unknown".to_string()
                } else {
                    trimmed.to_string()
                }
            }
            BreakdownNormalizer::Resolution => {
                let formatted = resolution_label(&row.label);
                if formatted.is_empty() {
                    "Unknown".to_string()
                } else {
                    formatted
                }
            }
            BreakdownNormalizer::Codec => {
                let formatted = codec_label(&row.label);
                if formatted.is_empty() {
                    "Unknown".to_string()
                } else {
                    formatted
                }
            }
            BreakdownNormalizer::VideoCodec => {
                if is_audio_only_codec(&row.label) {
                    excluded_any = true;
                    continue;
                }
                let formatted = codec_label(&row.label);
                if formatted.is_empty() {
                    "Unknown".to_string()
                } else {
                    formatted
                }
            }
            BreakdownNormalizer::HwAccel => hw_accel_breakdown_label(&row.label),
        };
        let entry = merged
            .entry(label.clone())
            .or_insert_with(|| BreakdownEntry {
                label,
                count: 0,
                pct: 0.0,
                watch_time_secs: 0,
                data_used_bytes: 0,
            });
        entry.count = entry.count.saturating_add(row.count.max(0));
        if row.pct.is_finite() {
            entry.pct += row.pct.max(0.0);
        }
        entry.watch_time_secs = entry
            .watch_time_secs
            .saturating_add(row.watch_time_secs.max(0));
        entry.data_used_bytes = entry
            .data_used_bytes
            .saturating_add(row.data_used_bytes.max(0));
    }
    let mut out: Vec<BreakdownEntry> = merged.into_values().collect();
    if excluded_any {
        let total_count: i64 = out.iter().map(|entry| entry.count.max(0)).sum();
        if total_count > 0 {
            for entry in &mut out {
                entry.pct = (entry.count.max(0) as f64 / total_count as f64) * 100.0;
            }
        }
    }
    out.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| {
            let a_unknown = a.label == "Unknown";
            let b_unknown = b.label == "Unknown";
            a_unknown
                .cmp(&b_unknown)
                .then_with(|| a.label.cmp(&b.label))
        })
    });
    out
}

pub(super) fn transcode_acceleration_total(
    transcode_count: i64,
    hw_rows: &[BreakdownEntry],
) -> i64 {
    if transcode_count > 0 {
        transcode_count
    } else {
        hw_rows.iter().map(|row| row.count.max(0)).sum()
    }
}

pub(super) fn breakdown_progress_class(label: &str) -> &'static str {
    if label.trim() == "Unknown" {
        "w-full [--af-progress-fill:var(--af-fg-muted)]"
    } else {
        "w-full"
    }
}

#[component]
fn BreakdownList(
    title: &'static str,
    rows: Vec<BreakdownEntry>,
    #[prop(optional)] subtitle: Option<String>,
    #[prop(default = BreakdownNormalizer::Plain)] normalizer: BreakdownNormalizer,
) -> impl IntoView {
    let context = app();
    let rows = prepare_breakdown_rows(rows, normalizer);
    let total_rows = rows.len();
    view! {
        <section
            class="space-y-3 min-w-0"
            aria-label=move || tt(context, title)
        >
            <div class="flex flex-wrap items-baseline justify-between gap-2">
                <h3 class="af-caps">{move || tt(context, title)}</h3>
                {subtitle.filter(|s| !s.is_empty()).map(|sub| view! {
                    <span class="text-xs text-slate-400 tabular-nums">{sub}</span>
                })}
            </div>
            {if total_rows == 0 {
                view! {
                    <p class="text-xs text-slate-400">
                        {move || tt(context, "No matching telemetry in this window.")}
                    </p>
                }
                .into_any()
            } else {
                view! {
                    <ul class="space-y-2.5 text-xs">
                        {rows
                            .into_iter()
                            .take(6)
                            .map(|row| {
                                let label = if row.label.trim().is_empty() {
                                    "Unknown".to_string()
                                } else {
                                    row.label.clone()
                                };
                                let label_class = if label == "Unknown" {
                                    "font-medium text-slate-400 truncate"
                                } else {
                                    "font-medium text-slate-200 truncate"
                                };
                                let progress_class = breakdown_progress_class(&label);
                                let clamped_pct = if row.pct.is_finite() {
                                    row.pct.clamp(0.0, 100.0)
                                } else {
                                    0.0
                                };
                                let pct_text = format!("{clamped_pct:.1}%");
                                let count_text = row.count.to_string();
                                let aria_label_text = label.clone();
                                view! {
                                    <li class="space-y-1">
                                        <div class="flex items-center justify-between gap-2">
                                            <span class=label_class>
                                                {tt(context, &label)}
                                            </span>
                                            <span class="text-slate-400 font-mono shrink-0">
                                                {format!("{count_text} ({pct_text})")}
                                            </span>
                                        </div>
                                        <progress
                                            class=progress_class
                                            max="100"
                                            value=format!("{clamped_pct:.1}")
                                            aria-label=move || tt(context, &aria_label_text)
                                        ></progress>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
                .into_any()
            }}
        </section>
    }
}

/// Formats a top-title display label without duplicating series names (`Friends — Friends`).
pub(super) fn format_top_title_label(series_name: &str, item_name: &str) -> String {
    let series = series_name.trim();
    let item = item_name.trim();
    if series.is_empty() {
        return item.to_string();
    }
    if item.is_empty() || series.eq_ignore_ascii_case(item) {
        return series.to_string();
    }
    let item_lower = item.to_ascii_lowercase();
    let series_lower = series.to_ascii_lowercase();
    for sep in [" — ", " - "] {
        let prefix = format!("{series_lower}{sep}");
        if let Some(rest) = item_lower.strip_prefix(&prefix) {
            if rest.trim().eq_ignore_ascii_case(&series_lower) {
                return series.to_string();
            }
            return item.to_string();
        }
    }
    format!("{series} — {item}")
}

pub(super) fn format_top_title_tokens(
    title: &StreamingTitleStat,
    fallback: &str,
) -> (String, Vec<String>) {
    let base = format_top_title_label(&title.series_name, &title.item_name);
    let label = if base.is_empty() {
        fallback.to_string()
    } else {
        base
    };
    let spec_tokens = [
        resolution_label(&title.video_resolution),
        codec_label(&title.video_codec),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    (label, spec_tokens)
}

pub(super) fn playback_method_meta_tokens(
    context: crate::state::AppContext,
    unique_users: i64,
    unique_titles: i64,
    avg_completion_pct: f64,
) -> Vec<String> {
    let mut tokens = vec![
        tt_with(
            context,
            "{count} viewers",
            &[("count", &unique_users.to_string())],
        ),
        tt_with(
            context,
            "{count} titles",
            &[("count", &unique_titles.to_string())],
        ),
    ];
    if avg_completion_pct.is_finite() && avg_completion_pct > 0.0 {
        tokens.push(tt_with(
            context,
            "{pct}% avg completion",
            &[("pct", &format!("{avg_completion_pct:.1}"))],
        ));
    }
    tokens
}

pub(super) struct DistributionMemos {
    pub analytics: Memo<DashboardAnalytics>,
    pub play_points: Memo<Vec<Point>>,
    pub bw_points: Memo<Vec<Point>>,
    pub has_charts: Memo<bool>,
}

pub(super) fn analytics_memo(decoded: Memo<Dashboard>) -> Memo<DashboardAnalytics> {
    Memo::new(move |_| decoded.with(|d| d.analytics.clone()))
}

pub(super) fn play_points_memo(analytics: Memo<DashboardAnalytics>) -> Memo<Vec<Point>> {
    Memo::new(move |_| {
        analytics.with(|a| {
            a.time_series
                .iter()
                .filter_map(|row| {
                    Some(Point {
                        x: af_web_core::charts::parse_utc_timestamp_str_ms(&row.date)?,
                        y: row.plays as f64,
                    })
                })
                .collect::<Vec<_>>()
        })
    })
}

pub(super) fn bw_points_memo(analytics: Memo<DashboardAnalytics>) -> Memo<Vec<Point>> {
    Memo::new(move |_| {
        analytics.with(|a| {
            a.time_series
                .iter()
                .filter_map(|row| {
                    Some(Point {
                        x: af_web_core::charts::parse_utc_timestamp_str_ms(&row.date)?,
                        y: row.peak_bandwidth_mbps,
                    })
                })
                .collect::<Vec<_>>()
        })
    })
}

pub(super) fn has_charts_memo(
    play_points: Memo<Vec<Point>>,
    bw_points: Memo<Vec<Point>>,
) -> Memo<bool> {
    Memo::new(move |_| !play_points.with(Vec::is_empty) || !bw_points.with(Vec::is_empty))
}

pub(super) fn distribution_memos(decoded: Memo<Dashboard>) -> DistributionMemos {
    let analytics = analytics_memo(decoded);
    let play_points = play_points_memo(analytics);
    let bw_points = bw_points_memo(analytics);
    let has_charts = has_charts_memo(play_points, bw_points);
    DistributionMemos {
        analytics,
        play_points,
        bw_points,
        has_charts,
    }
}

pub(super) fn imported_estimates_memo(decoded: Memo<Dashboard>) -> Memo<Vec<HistoryEstimate>> {
    Memo::new(move |_| decoded.with(|d| d.analytics.historical_estimates.clone()))
}

#[component]
pub(super) fn DashboardDistributions(
    decoded: Memo<Dashboard>,
    children: Children,
) -> impl IntoView {
    let context = app();
    let DistributionMemos {
        analytics,
        play_points,
        bw_points,
        has_charts,
    } = distribution_memos(decoded);
    view! {
        <Section title="Distribution & Trends">
            {children()}
            <div class="space-y-8">
                {move || {
                    let analytics = analytics.get();
                    let locale = crate::tabs::l10n::locale(context);
                    let watch_text = duration(&locale, Some(analytics.total_watch_time_secs.max(0) as f64));
                    let data_text = crate::tabs::settings::bytes(analytics.total_data_used_bytes.max(0) as f64);
                    let bw_text = format!("{:.1} Mbps", analytics.peak_bandwidth_mbps.max(0.0));
                    let stream_rows = analytics.stream_types.rows(analytics.total_plays);
                    let stream_segments = stream_type_bar_segments(&stream_rows);
                    let media_rows = analytics.media_type_breakdown.clone();
                    let res_rows = analytics.resolution_breakdown.clone();
                    let codec_rows = analytics.codec_breakdown.clone();
                    let video_codec_subtitle =
                        video_codec_breakdown_subtitle_total(&codec_rows).map(|count| {
                            tt_with(
                                context,
                                "of {count} video plays",
                                &[("count", &count.to_string())],
                            )
                        });
                    let audio_rows = analytics.audio_codec_breakdown.clone();
                    let client_rows = analytics.client_breakdown.clone();
                    let hw_rows = analytics.hw_accel_breakdown.clone();
                    let has_extra_breakdowns =
                        !audio_rows.is_empty() || !client_rows.is_empty() || !hw_rows.is_empty();
                    let avg_comp = analytics.avg_completion_pct;
                    view! {
                        <div class="space-y-8">
                            <div class="grid grid-cols-2 lg:grid-cols-4 gap-x-8 gap-y-4 text-sm">
                                <div class="min-w-0">
                                    <p class="af-caps">{move || tt(context, "Total plays")}</p>
                                    <p class="text-2xl font-semibold tabular-nums mt-1">{analytics.total_plays}</p>
                                </div>
                                <div class="min-w-0">
                                    <p class="af-caps">{move || tt(context, "Watch time")}</p>
                                    <p class="text-2xl font-semibold tabular-nums mt-1">{watch_text}</p>
                                </div>
                                <div class="min-w-0">
                                    <p class="af-caps">{move || tt(context, "Data transferred")}</p>
                                    <p class="text-2xl font-semibold tabular-nums mt-1">{data_text}</p>
                                </div>
                                <div class="min-w-0">
                                    <p class="af-caps">{move || tt(context, "Peak bandwidth")}</p>
                                    <p class="text-2xl font-semibold tabular-nums mt-1">{bw_text}</p>
                                </div>
                            </div>

                            <section
                                class="space-y-3 min-w-0"
                                aria-label=move || tt(context, "Playback method breakdown")
                            >
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <h3 class="af-caps">{move || tt(context, "Playback method breakdown")}</h3>
                                    <div class="af-fact-dd max-w-full text-xs text-slate-400 tabular-nums">
                                        <div class="af-fact-line">
                                            {playback_method_meta_tokens(
                                                context,
                                                analytics.unique_users,
                                                analytics.unique_titles,
                                                avg_comp,
                                            )
                                            .into_iter()
                                            .map(|token| {
                                                let tip = token.clone();
                                                view! {
                                                    <span class="af-fact-token">
                                                        <span class="af-fact-token-text" title=tip>{token}</span>
                                                    </span>
                                                }
                                            })
                                            .collect_view()}
                                        </div>
                                    </div>
                                </div>
                                <svg
                                    viewBox="0 0 100 6"
                                    preserveAspectRatio="none"
                                    class="af-meter h-1.5"
                                    role="img"
                                    aria-label=move || tt(context, "Playback method breakdown")
                                >
                                    {stream_segments
                                        .into_iter()
                                        .map(|(_, x, width, fill_cls)| {
                                            view! {
                                                <rect
                                                    x=format!("{x:.2}")
                                                    y="0"
                                                    width=format!("{width:.2}")
                                                    height="6"
                                                    class=fill_cls
                                                />
                                            }
                                        })
                                        .collect_view()}
                                </svg>
                                <div class="grid grid-cols-2 sm:grid-cols-4 gap-3 text-xs">
                                    {stream_rows
                                        .into_iter()
                                        .map(|(label, count, pct, color)| {
                                            let dot = format!("inline-block w-2.5 h-2.5 rounded-full {color}");
                                            view! {
                                                <div class="flex items-center gap-2">
                                                    <span class=dot aria-hidden="true"></span>
                                                    <span>
                                                        {format!("{}: {} ({:.1}%)", tt(context, label), count, pct)}
                                                    </span>
                                                </div>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            </section>

                            <div class="grid md:grid-cols-3 gap-x-10 gap-y-8">
                                <BreakdownList title="Media format distribution" rows=media_rows />
                                <BreakdownList title="Resolution distribution" rows=res_rows normalizer=BreakdownNormalizer::Resolution />
                                <BreakdownList title="Source video codec" rows=codec_rows normalizer=BreakdownNormalizer::VideoCodec subtitle=video_codec_subtitle.unwrap_or_default() />
                            </div>

                            {has_extra_breakdowns.then(|| {
                                let hw_total = transcode_acceleration_total(
                                    analytics.stream_types.transcode_count,
                                    &hw_rows,
                                );
                                let hw_subtitle = (!hw_rows.is_empty() && hw_total > 0).then(|| {
                                    tt_with(
                                        context,
                                        "of {count} transcodes",
                                        &[("count", &hw_total.to_string())],
                                    )
                                });
                                view! {
                                    <div class="grid md:grid-cols-3 gap-x-10 gap-y-8">
                                        <BreakdownList title="Audio codec distribution" rows=audio_rows normalizer=BreakdownNormalizer::Codec />
                                        <BreakdownList title="Client distribution" rows=client_rows />
                                        <BreakdownList title="Transcode acceleration" rows=hw_rows normalizer=BreakdownNormalizer::HwAccel subtitle=hw_subtitle.unwrap_or_default() />
                                    </div>
                                }
                            })}
                        </div>
                    }
                }}

                <Show when=move || has_charts.get()>
                    <div class="grid lg:grid-cols-2 gap-x-10 gap-y-8">
                        <div>
                            <h4 class="af-caps mb-2">{move || tt(context, "Plays over time")}</h4>
                            <AreaChart
                                points=play_points
                                label="Plays over time"
                                primary_label="Plays"
                                value_format=ChartValueFormat::Count
                                time_format=ChartTimeFormat::Date
                            />
                        </div>
                        <div>
                            <h4 class="af-caps mb-2">{move || tt(context, "Peak bandwidth (Mbps)")}</h4>
                            <AreaChart
                                points=bw_points
                                label="Peak bandwidth (Mbps)"
                                primary_label="Peak bandwidth"
                                value_format=ChartValueFormat::Mbps
                                time_format=ChartTimeFormat::Date
                            />
                        </div>
                    </div>
                </Show>

                {move || {
                    let (top_users, top_titles) =
                        analytics.with(|a| (a.top_users.clone(), a.top_titles.clone()));
                    let locale = crate::tabs::l10n::locale(context);
                    (!top_users.is_empty() || !top_titles.is_empty()).then(|| {
                        view! {
                            <div class="grid lg:grid-cols-2 gap-x-10 gap-y-8 text-xs">
                                <section
                                    class="space-y-2 min-w-0"
                                    aria-label=move || tt(context, "Top watchers")
                                >
                                    <h3 class="af-caps">{move || tt(context, "Top watchers")}</h3>
                                    {if top_users.is_empty() {
                                        view! { <p class="text-slate-400">{move || tt(context, "No matching telemetry in this window.")}</p> }.into_any()
                                    } else {
                                        view! {
                                            <ul class="divide-y divide-[var(--af-rule-soft)]">
                                                {top_users
                                                    .iter()
                                                    .take(5)
                                                    .map(|u| {
                                                        let name = if u.user_name.is_empty() { tt(context, "Unknown") } else { u.user_name.clone() };
                                                        let watch = duration(&locale, Some(u.total_watch_secs.max(0) as f64));
                                                        let data = crate::tabs::settings::bytes(u.total_data_bytes.max(0) as f64);
                                                        let meta_tokens = [
                                                            tt_with(context, "{count} plays", &[("count", &u.total_plays.to_string())]),
                                                            watch,
                                                            data,
                                                        ];
                                                        view! {
                                                            <li class="py-2 flex items-center justify-between gap-2">
                                                                <span class="font-medium truncate">{name}</span>
                                                                <div class="af-fact-dd text-slate-400 font-mono tabular-nums shrink-0 max-w-full">
                                                                    <div class="af-fact-line">
                                                                        {meta_tokens
                                                                            .into_iter()
                                                                            .map(|token| {
                                                                                let tip = token.clone();
                                                                                view! {
                                                                                    <span class="af-fact-token">
                                                                                        <span class="af-fact-token-text" title=tip>{token}</span>
                                                                                    </span>
                                                                                }
                                                                            })
                                                                            .collect_view()}
                                                                    </div>
                                                                </div>
                                                            </li>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </ul>
                                        }.into_any()
                                    }}
                                </section>
                                <section
                                    class="space-y-2 min-w-0"
                                    aria-label=move || tt(context, "Top titles")
                                >
                                    <h3 class="af-caps">{move || tt(context, "Top titles")}</h3>
                                    {if top_titles.is_empty() {
                                        view! { <p class="text-slate-400">{move || tt(context, "No matching telemetry in this window.")}</p> }.into_any()
                                    } else {
                                        view! {
                                            <ul class="divide-y divide-[var(--af-rule-soft)]">
                                                {top_titles
                                                    .iter()
                                                    .take(5)
                                                    .map(|t| {
                                                        let unknown = tt(context, "Unknown");
                                                        let (title_text, format_tokens) = format_top_title_tokens(t, &unknown);
                                                        let data = crate::tabs::settings::bytes(t.total_data_bytes.max(0) as f64);
                                                        let meta_tokens = [
                                                            tt_with(context, "{count} plays", &[("count", &t.total_plays.to_string())]),
                                                            data,
                                                        ];
                                                        view! {
                                                            <li class="py-2 flex items-start justify-between gap-3">
                                                                <div class="min-w-0 flex-1">
                                                                    <span class="block font-medium break-words leading-snug">
                                                                        {title_text}
                                                                    </span>
                                                                    {(!format_tokens.is_empty()).then(|| view! {
                                                                        <div class="af-fact-dd text-[11px] text-slate-400 mt-0.5 leading-snug">
                                                                            <div class="af-fact-line">
                                                                                {format_tokens
                                                                                    .into_iter()
                                                                                    .map(|token| {
                                                                                        let tip = token.clone();
                                                                                        view! {
                                                                                            <span class="af-fact-token">
                                                                                                <span class="af-fact-token-text" title=tip>{token}</span>
                                                                                            </span>
                                                                                        }
                                                                                    })
                                                                                    .collect_view()}
                                                                            </div>
                                                                        </div>
                                                                    })}
                                                                </div>
                                                                <div class="af-fact-dd text-slate-400 font-mono shrink-0 tabular-nums leading-snug max-w-full">
                                                                    <div class="af-fact-line">
                                                                        {meta_tokens
                                                                            .into_iter()
                                                                            .map(|token| {
                                                                                let tip = token.clone();
                                                                                view! {
                                                                                    <span class="af-fact-token">
                                                                                        <span class="af-fact-token-text" title=tip>{token}</span>
                                                                                    </span>
                                                                                }
                                                                            })
                                                                            .collect_view()}
                                                                    </div>
                                                                </div>
                                                            </li>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </ul>
                                        }.into_any()
                                    }}
                                </section>
                            </div>
                        }
                    })
                }}
            </div>
        </Section>
    }
}

#[component]
pub(super) fn ImportedEstimates(
    decoded: Memo<Dashboard>,
    window: RwSignal<String>,
) -> impl IntoView {
    let context = app();
    let estimates = imported_estimates_memo(decoded);
    view! {
            <Section title="Imported history estimates">
                <div class="space-y-3">
                    <label class="text-xs text-slate-400">
                        {move || tt(context, "Estimate window ")}
                        <select
                            class="af-input"
                            prop:value=move || window.get()
                            on:change=move |e| window.set(event_target_value(&e))
                        >
                            <option value="7">{move || tt(context, "7 days")}</option>
                            <option value="30">{move || tt(context, "30 days")}</option>
                            <option value="90">{move || tt(context, "90 days")}</option>
                            <option value="all">{move || tt(context, "All time")}</option>
                        </select>
                    </label>
                    <p class="text-xs text-amber-300">
                        {move || tt(
                            context,
                            "Item runtimes and legacy estimates are shown separately. They are not confirmed elapsed watch time and must not be added together.",
                        )}
                    </p>
                    {move || {
                        estimates
                            .get()
                            .into_iter()
                            .map(|estimate| {
                                let points = estimate.time_series.iter().filter_map(|row| Some(Point {
                                    x: timestamp(&row.date)? as f64,
                                    y: row.watch_time_secs? / 3600.0,
                                })).collect::<Vec<_>>();
                                view! {
                                    <div class="border-t border-[var(--af-border-hairline)] pt-3">
                                        <h3 class="font-semibold">
                                            {move || display(context, &estimate.provenance)}
                                        </h3>
                                        <p class="text-sm text-slate-400">
                                            {move || tt_with(context, "{records} records · {estimated} estimated · {undated} undated", &[("records", &(display(context, &estimate.records)).to_string()), ("estimated", &(duration(&crate::tabs::l10n::locale(context), estimate.reported_watch_time_secs)).to_string()), ("undated", &(display(context, &estimate.undated_records)).to_string())])}
                                        </p>
                                        <LineChart
                                            points=Signal::stored(points)
                                            label="Imported estimated watch hours by stored UTC date"
                                        />
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </Section>
    }
}

#[cfg(test)]
mod distribution_bar_tests {
    use super::{
        breakdown_progress_class, distribution_memos, format_top_title_label,
        format_top_title_tokens, hw_accel_breakdown_label, imported_estimates_memo,
        playback_method_meta_tokens, prepare_breakdown_rows, stream_type_bar_segments,
        transcode_acceleration_total, video_codec_breakdown_subtitle_total, BreakdownNormalizer,
        DistributionMemos,
    };
    use crate::tabs::contracts;
    use crate::tabs::streaming::types::{
        AnalyticsTimeSeriesPoint, BreakdownEntry, Dashboard, DashboardAnalytics, HistoryEstimate,
        PlaybackSession, StreamingTitleStat,
    };
    use leptos::prelude::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn row(label: &str, count: i64, pct: f64) -> BreakdownEntry {
        BreakdownEntry {
            label: label.to_string(),
            count,
            pct,
            ..Default::default()
        }
    }

    #[test]
    fn stream_type_bar_segments_accumulate_offsets_and_clamp_overflow() {
        let rows = [
            ("Direct Play", 6, 60.0, "bg-emerald-400"),
            ("Direct Stream", 2, 20.0, "bg-cyan-400"),
            ("Transcode", 3, 35.0, "bg-amber-400"),
            ("Unknown", 0, 0.0, "bg-slate-400"),
        ];
        let segments = stream_type_bar_segments(&rows);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0], ("Direct Play", 0.0, 60.0, "fill-emerald-400"));
        assert_eq!(segments[1], ("Direct Stream", 60.0, 20.0, "fill-cyan-400"));
        assert_eq!(segments[2], ("Transcode", 80.0, 20.0, "fill-amber-400"));
    }

    #[test]
    fn breakdowns_sort_by_count_and_normalize_resolutions_and_codecs() {
        // FN6 + Contract 9: resolution buckets share one family; Audio / FLAC -> Audio only;
        // duplicate aliases merge and sort by count descending.
        let resolutions = prepare_breakdown_rows(
            vec![
                row("4K HDR", 100, 23.9),
                row("2160p", 64, 15.3),
                row("1080p", 202, 48.3),
                row("Audio / FLAC", 52, 12.5),
            ],
            BreakdownNormalizer::Resolution,
        );
        let ordered: Vec<(&str, i64)> = resolutions
            .iter()
            .map(|r| (r.label.as_str(), r.count))
            .collect();
        assert_eq!(
            ordered,
            vec![("1080p FHD", 202), ("4K UHD", 164), ("Audio only", 52)]
        );
        assert!((resolutions[1].pct - 39.2).abs() < 1e-6);

        // FN6: Source video codec excludes audio-only codecs (FLAC, AAC, etc.)
        // and re-normalizes share over remaining video plays.
        let raw_video_codecs = vec![
            row("H.264 / AVC", 40, 9.6),
            row("h264", 14, 3.3),
            row("HEVC / H.265", 228, 54.5),
            row("AV1", 84, 20.1),
            row("FLAC", 52, 12.5),
        ];
        assert_eq!(
            video_codec_breakdown_subtitle_total(&raw_video_codecs),
            Some(366)
        );
        let video_codecs =
            prepare_breakdown_rows(raw_video_codecs, BreakdownNormalizer::VideoCodec);
        assert_eq!(video_codecs.len(), 3);
        assert_eq!(video_codecs[0].label, "HEVC");
        assert_eq!(video_codecs[0].count, 228);
        assert!((video_codecs[0].pct - (228.0 / 366.0 * 100.0)).abs() < 1e-6);
        assert_eq!(video_codecs[1].label, "AV1");
        assert_eq!(video_codecs[1].count, 84);
        assert_eq!(video_codecs[2].label, "H.264");
        assert_eq!(video_codecs[2].count, 54);

        // When no audio-only codecs are present, subtitle is None and backend pct is preserved.
        let pure_video_raw = vec![row("HEVC", 8, 66.7), row("h264", 4, 33.3)];
        assert_eq!(video_codec_breakdown_subtitle_total(&pure_video_raw), None);
        let pure_video = prepare_breakdown_rows(pure_video_raw, BreakdownNormalizer::VideoCodec);
        assert!((pure_video[0].pct - 66.7).abs() < 1e-6);

        // Audio-only window leaves Source video codec empty.
        let audio_only_raw = vec![row("FLAC", 52, 100.0)];
        assert_eq!(video_codec_breakdown_subtitle_total(&audio_only_raw), None);
        assert!(prepare_breakdown_rows(audio_only_raw, BreakdownNormalizer::VideoCodec).is_empty());

        let audio_codecs = prepare_breakdown_rows(
            vec![
                row("TRUEHD", 112, 26.8),
                row("EAC3", 168, 40.2),
                row("aac", 86, 20.6),
                row("Unknown", 12, 2.9),
            ],
            BreakdownNormalizer::Codec,
        );
        let audio_labels: Vec<&str> = audio_codecs.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(audio_labels, vec!["E-AC-3", "TrueHD", "AAC", "Unknown"]);
    }

    #[test]
    fn hw_accel_breakdown_handles_unknown_software_audio_only_and_transcode_total() {
        assert_eq!(hw_accel_breakdown_label(""), "Unknown");
        assert_eq!(hw_accel_breakdown_label("Unknown"), "Unknown");
        assert_eq!(hw_accel_breakdown_label("unknown"), "Unknown");
        assert_eq!(hw_accel_breakdown_label("none"), "Software");
        assert_eq!(hw_accel_breakdown_label("SOFTWARE"), "Software");
        assert_eq!(hw_accel_breakdown_label("cpu"), "Software");
        assert_eq!(hw_accel_breakdown_label("Software CPU"), "Software");
        assert_eq!(hw_accel_breakdown_label("audio-only"), "Audio only");
        assert_eq!(hw_accel_breakdown_label("AUDIO-ONLY"), "Audio only");
        assert_eq!(hw_accel_breakdown_label("Audio only"), "Audio only");
        assert_eq!(hw_accel_breakdown_label("audio_only"), "Audio only");
        assert_eq!(hw_accel_breakdown_label("nvenc"), "NVENC");
        assert_eq!(hw_accel_breakdown_label("HW"), "HW");

        let rows = prepare_breakdown_rows(
            vec![
                row("Software", 10, 15.6),
                row("Unknown", 10, 15.6),
                row("audio-only", 3, 4.6875),
                row("Audio only", 2, 3.125),
                row("audio_only", 1, 1.5625),
                row("NVENC", 38, 59.4),
            ],
            BreakdownNormalizer::HwAccel,
        );
        // Count descending, with Unknown after named buckets on ties, and audio-only/Audio only merged.
        let ordered: Vec<(&str, i64)> = rows.iter().map(|r| (r.label.as_str(), r.count)).collect();
        assert_eq!(
            ordered,
            vec![
                ("NVENC", 38),
                ("Software", 10),
                ("Unknown", 10),
                ("Audio only", 6),
            ]
        );
        assert!((rows[3].pct - 9.375).abs() < 1e-6);
        assert_eq!(transcode_acceleration_total(64, &rows), 64);
        assert_eq!(transcode_acceleration_total(0, &rows), 64);
        assert_eq!(transcode_acceleration_total(0, &[]), 0);
    }

    #[test]
    fn unknown_breakdown_bar_uses_muted_progress_fill_token() {
        assert_eq!(
            breakdown_progress_class("Unknown"),
            "w-full [--af-progress-fill:var(--af-fg-muted)]"
        );
        assert_eq!(
            breakdown_progress_class("  Unknown  "),
            "w-full [--af-progress-fill:var(--af-fg-muted)]"
        );
        for named in [
            "NVENC",
            "Software",
            "Audio only",
            "Movie",
            "1080p FHD",
            "HEVC",
        ] {
            assert_eq!(breakdown_progress_class(named), "w-full", "label={named:?}");
        }
    }

    #[test]
    fn playback_method_meta_tokens_localize_without_literal_middot() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            context.locale.set("en".into());
            let with_comp = playback_method_meta_tokens(context, 6, 142, 86.4);
            assert_eq!(
                with_comp,
                vec![
                    "6 viewers".to_string(),
                    "142 titles".to_string(),
                    "86.4% avg completion".to_string(),
                ]
            );
            let without_comp = playback_method_meta_tokens(context, 6, 142, 0.0);
            assert_eq!(
                without_comp,
                vec!["6 viewers".to_string(), "142 titles".to_string()]
            );
            assert_eq!(
                playback_method_meta_tokens(context, 6, 142, f64::NAN),
                vec!["6 viewers".to_string(), "142 titles".to_string()]
            );

            for locale in ["en", "de", "dk", "es", "fr", "zh"] {
                context.locale.set(locale.into());
                let tokens = playback_method_meta_tokens(context, 3, 12, 86.0);
                assert_eq!(tokens.len(), 3, "locale={locale}");
                for token in &tokens {
                    assert!(
                        !token.contains('·'),
                        "locale={locale} token={token:?} must not contain literal middot"
                    );
                }
            }
        });
    }

    #[test]
    fn top_title_label_never_duplicates_series_name_and_splits_format_spec() {
        // Production "Friends — Friends (1080p FHD · H264)" shape.
        assert_eq!(format_top_title_label("Friends", "Friends"), "Friends");
        assert_eq!(format_top_title_label("Friends", "friends"), "Friends");
        assert_eq!(
            format_top_title_label("Friends", "Friends — Friends"),
            "Friends"
        );
        let friends = StreamingTitleStat {
            series_name: "Friends".into(),
            item_name: "Friends".into(),
            video_resolution: "1080p".into(),
            video_codec: "H264".into(),
            ..Default::default()
        };
        let (friends_title, friends_tokens) = format_top_title_tokens(&friends, "Unknown");
        assert_eq!(friends_title, "Friends");
        assert_eq!(
            friends_tokens,
            vec!["1080p FHD".to_string(), "H.264".to_string()]
        );
        assert!(friends_tokens.iter().all(|token| !token.contains('·')));

        let horizon = StreamingTitleStat {
            item_name: "Interstellar Horizon".into(),
            video_resolution: "4K HDR".into(),
            video_codec: "hevc".into(),
            ..Default::default()
        };
        assert_eq!(
            format_top_title_tokens(&horizon, "Unknown"),
            (
                "Interstellar Horizon".to_string(),
                vec!["4K UHD".to_string(), "HEVC".to_string()],
            )
        );

        let audio_only = StreamingTitleStat {
            item_name: "Ambient Mix".into(),
            video_resolution: "".into(),
            video_codec: "flac".into(),
            ..Default::default()
        };
        assert_eq!(
            format_top_title_tokens(&audio_only, "Unknown"),
            ("Ambient Mix".to_string(), vec!["FLAC".to_string()])
        );

        assert_eq!(
            format_top_title_label("Severance", "S02E04 Woe's Hollow"),
            "Severance — S02E04 Woe's Hollow"
        );
        assert_eq!(
            format_top_title_label("Severance", "Severance — Woe's Hollow"),
            "Severance — Woe's Hollow"
        );
        assert_eq!(format_top_title_label("", "Blended"), "Blended");
        assert_eq!(format_top_title_label("The Pitt", ""), "The Pitt");
    }

    #[test]
    fn analytics_and_estimates_memos_skip_live_only_poll_updates() {
        let owner = Owner::new();
        owner.with(|| {
            let initial = Dashboard {
                updated_at: "2026-12-01T20:00:00Z".into(),
                analytics: DashboardAnalytics {
                    total_plays: 418,
                    time_series: vec![AnalyticsTimeSeriesPoint {
                        date: "2026-12-01".into(),
                        plays: 14,
                        peak_bandwidth_mbps: 42.5,
                        ..Default::default()
                    }],
                    historical_estimates: vec![HistoryEstimate {
                        provenance: "imported_event".into(),
                        records: "120".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            };
            let dashboard = RwSignal::new(initial);
            let decoded = Memo::new(move |_| dashboard.get());
            let DistributionMemos {
                analytics,
                play_points,
                bw_points,
                has_charts,
            } = distribution_memos(decoded);
            let estimates = imported_estimates_memo(decoded);

            let analytics_runs = Arc::new(AtomicUsize::new(0));
            let play_runs = Arc::new(AtomicUsize::new(0));
            let bw_runs = Arc::new(AtomicUsize::new(0));
            let charts_runs = Arc::new(AtomicUsize::new(0));
            let estimates_runs = Arc::new(AtomicUsize::new(0));

            let a_runs = analytics_runs.clone();
            let p_runs = play_runs.clone();
            let b_runs = bw_runs.clone();
            let c_runs = charts_runs.clone();
            let e_runs = estimates_runs.clone();

            let analytics_obs = Memo::new(move |_| {
                a_runs.fetch_add(1, Ordering::SeqCst);
                analytics.with(|a| a.total_plays)
            });
            let play_obs = Memo::new(move |_| {
                p_runs.fetch_add(1, Ordering::SeqCst);
                play_points.with(|pts| pts.iter().map(|p| p.y as i64).sum::<i64>())
            });
            let bw_obs = Memo::new(move |_| {
                b_runs.fetch_add(1, Ordering::SeqCst);
                bw_points.with(|pts| pts.len())
            });
            let charts_obs = Memo::new(move |_| {
                c_runs.fetch_add(1, Ordering::SeqCst);
                has_charts.get()
            });
            let estimates_obs = Memo::new(move |_| {
                e_runs.fetch_add(1, Ordering::SeqCst);
                estimates.with(Vec::len)
            });

            assert_eq!(analytics_obs.get(), 418);
            assert_eq!(play_obs.get(), 14);
            assert_eq!(bw_obs.get(), 1);
            assert!(charts_obs.get());
            assert_eq!(estimates_obs.get(), 1);
            assert_eq!(analytics_runs.load(Ordering::SeqCst), 1);
            assert_eq!(play_runs.load(Ordering::SeqCst), 1);
            assert_eq!(bw_runs.load(Ordering::SeqCst), 1);
            assert_eq!(charts_runs.load(Ordering::SeqCst), 1);
            assert_eq!(estimates_runs.load(Ordering::SeqCst), 1);

            // Simulate a 5s live poll updating only active_sessions and updated_at.
            dashboard.update(|d| {
                d.updated_at = "2026-12-01T20:00:05Z".into();
                d.active_sessions.push(PlaybackSession {
                    session_id: "s1".into(),
                    position_secs: Some(125.0),
                    ..Default::default()
                });
            });
            assert_eq!(analytics_obs.get(), 418);
            assert_eq!(play_obs.get(), 14);
            assert_eq!(bw_obs.get(), 1);
            assert!(charts_obs.get());
            assert_eq!(estimates_obs.get(), 1);
            assert_eq!(analytics_runs.load(Ordering::SeqCst), 1);
            assert_eq!(play_runs.load(Ordering::SeqCst), 1);
            assert_eq!(bw_runs.load(Ordering::SeqCst), 1);
            assert_eq!(charts_runs.load(Ordering::SeqCst), 1);
            assert_eq!(estimates_runs.load(Ordering::SeqCst), 1);

            // Updating a non-timeseries analytics field updates analytics_obs,
            // while chart point memos and estimates_obs stay stable.
            dashboard.update(|d| {
                d.analytics.total_plays = 419;
            });
            assert_eq!(analytics_obs.get(), 419);
            assert_eq!(play_obs.get(), 14);
            assert_eq!(bw_obs.get(), 1);
            assert!(charts_obs.get());
            assert_eq!(estimates_obs.get(), 1);
            assert_eq!(analytics_runs.load(Ordering::SeqCst), 2);
            assert_eq!(play_runs.load(Ordering::SeqCst), 1);
            assert_eq!(bw_runs.load(Ordering::SeqCst), 1);
            assert_eq!(charts_runs.load(Ordering::SeqCst), 1);
            assert_eq!(estimates_runs.load(Ordering::SeqCst), 1);

            // Appending a timeseries point updates play_points and bw_points,
            // while has_charts (still true) and estimates stay unchanged.
            dashboard.update(|d| {
                d.analytics.time_series.push(AnalyticsTimeSeriesPoint {
                    date: "2026-12-02".into(),
                    plays: 9,
                    peak_bandwidth_mbps: 51.0,
                    ..Default::default()
                });
            });
            assert_eq!(play_obs.get(), 23);
            assert_eq!(bw_obs.get(), 2);
            assert!(charts_obs.get());
            assert_eq!(play_runs.load(Ordering::SeqCst), 2);
            assert_eq!(bw_runs.load(Ordering::SeqCst), 2);
            assert_eq!(charts_runs.load(Ordering::SeqCst), 1);
            assert_eq!(estimates_runs.load(Ordering::SeqCst), 1);

            // Clearing timeseries flips has_charts to false.
            dashboard.update(|d| {
                d.analytics.time_series.clear();
            });
            assert!(!charts_obs.get());
            assert_eq!(charts_runs.load(Ordering::SeqCst), 2);

            // Updating historical_estimates triggers estimates_obs.
            dashboard.update(|d| {
                d.analytics.historical_estimates.push(HistoryEstimate {
                    provenance: "legacy_import".into(),
                    records: "40".into(),
                    ..Default::default()
                });
            });
            assert_eq!(estimates_obs.get(), 2);
            assert_eq!(estimates_runs.load(Ordering::SeqCst), 2);
        });
    }

    #[test]
    fn analytics_tolerates_missing_or_null_extra_breakdowns_from_older_peers() {
        let older_missing = json!({
            "analytics": {
                "totalPlays": 42,
                "mediaTypeBreakdown": [{"label": "Movie", "count": 42, "pct": 100.0}],
                "resolutionBreakdown": [{"label": "1080p", "count": 42, "pct": 100.0}],
                "codecBreakdown": [{"label": "h264", "count": 42, "pct": 100.0}]
            }
        });
        let decoded: Dashboard = contracts::decode(&older_missing);
        assert_eq!(decoded.analytics.total_plays, 42);
        assert_eq!(decoded.analytics.codec_breakdown.len(), 1);
        assert!(decoded.analytics.audio_codec_breakdown.is_empty());
        assert!(decoded.analytics.client_breakdown.is_empty());
        assert!(decoded.analytics.hw_accel_breakdown.is_empty());

        let older_nulls = json!({
            "analytics": {
                "totalPlays": 12,
                "audioCodecBreakdown": null,
                "clientBreakdown": null,
                "hwAccelBreakdown": null
            }
        });
        let decoded_nulls: Dashboard = contracts::decode(&older_nulls);
        assert_eq!(decoded_nulls.analytics.total_plays, 12);
        assert!(decoded_nulls.analytics.audio_codec_breakdown.is_empty());
        assert!(decoded_nulls.analytics.client_breakdown.is_empty());
        assert!(decoded_nulls.analytics.hw_accel_breakdown.is_empty());
    }
}
