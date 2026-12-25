//! Worker rollups and charts for observed and imported history.
use super::common::*;
use super::history::HistoryQuery;
use super::types::*;
use af_models::api_streaming::patterns::{
    ConcurrencyBucketStatus, DrilldownReport, PatternsSummaryReport,
};
use af_web_core::charts::{ChartTimeFormat, ChartValueFormat, Point};
use af_web_core::worker::{StreamingSample, WorkerRequest, WorkerResponse};
use af_web_shared::l10n::{fmt_label, tt, tt_with};
use af_web_shared::state::{app, use_api_typed_when, worker_pool, ApiResource, PeerArea};
use af_web_ui::{AreaChart, Icon, IconName};
use leptos::prelude::*;
use std::collections::BTreeMap;
use wasm_bindgen_futures::spawn_local;

/// The breakdowns shown under "Cohort drilldowns".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CohortKind {
    Users,
    Clients,
    Items,
    Libraries,
    Genres,
}

/// One cohort row, whichever breakdown it comes from.
struct CohortRow {
    /// Parts of the name, joined with " · ".
    name: Vec<String>,
    /// Scoped identity shown under the name: provider, server and upstream ID.
    identity: String,
    plays: i64,
    watch_time_secs: i64,
    /// The history filters this row selects. `None` when they could match other rows too.
    filter: Option<BTreeMap<String, String>>,
}

/// The filter for a user, item or library. A display name is never an identity: if the server
/// did not send the full scoped identity, the row shows its totals without a link.
fn scoped_filter(
    provider: &str,
    server_id: &str,
    id_field: &str,
    id: &str,
) -> Option<BTreeMap<String, String>> {
    [
        ("provider", provider),
        ("serverId", server_id),
        (id_field, id),
    ]
    .into_iter()
    .map(|(field, value)| {
        let value = value.trim();
        (!value.is_empty() && value != "all").then(|| (field.to_string(), value.to_string()))
    })
    .collect()
}

/// The API groups client and device names together, including an explicit Unknown bucket.
fn known_name(name: &str) -> &str {
    let name = name.trim();
    if name.is_empty() {
        "Unknown"
    } else {
        name
    }
}

fn cohort_rows(kind: CohortKind, report: &DrilldownReport) -> Vec<CohortRow> {
    match kind {
        CohortKind::Users => report
            .users
            .iter()
            .map(|row| CohortRow {
                name: vec![row.user_name.clone()],
                identity: cohort_identity(&row.provider, &row.server_id, &row.user_id),
                plays: row.play_count,
                watch_time_secs: row.watch_time_secs,
                filter: scoped_filter(&row.provider, &row.server_id, "userId", &row.user_id),
            })
            .collect(),
        CohortKind::Clients => {
            // The client filters ignore case even when the grouping kept it apart. Never offer a
            // row whose filter would silently include another group.
            let key = |client: &str, device: &str| {
                (
                    known_name(client).to_ascii_lowercase(),
                    known_name(device).to_ascii_lowercase(),
                )
            };
            let mut groups = BTreeMap::new();
            for row in &report.clients {
                *groups
                    .entry(key(&row.client_name, &row.device_name))
                    .or_insert(0usize) += 1;
            }
            report
                .clients
                .iter()
                .map(|row| {
                    let client = known_name(&row.client_name).to_string();
                    let device = known_name(&row.device_name).to_string();
                    let unique = groups[&key(&client, &device)] == 1;
                    CohortRow {
                        name: vec![client.clone(), device.clone()],
                        identity: String::new(),
                        plays: row.play_count,
                        watch_time_secs: row.watch_time_secs,
                        filter: unique.then(|| {
                            BTreeMap::from([("client".into(), client), ("device".into(), device)])
                        }),
                    }
                })
                .collect()
        }
        CohortKind::Items => report
            .items
            .iter()
            .map(|row| CohortRow {
                name: vec![row.item_name.clone()],
                identity: cohort_identity(&row.provider, &row.server_id, &row.item_id),
                plays: row.play_count,
                watch_time_secs: row.watch_time_secs,
                filter: scoped_filter(&row.provider, &row.server_id, "itemId", &row.item_id),
            })
            .collect(),
        CohortKind::Libraries => report
            .libraries
            .iter()
            .map(|row| CohortRow {
                name: vec![row.library_name.clone()],
                identity: cohort_identity(&row.provider, &row.server_id, &row.library_id),
                plays: row.play_count,
                watch_time_secs: row.watch_time_secs,
                filter: scoped_filter(&row.provider, &row.server_id, "libraryId", &row.library_id),
            })
            .collect(),
        CohortKind::Genres => report
            .genres
            .iter()
            .map(|row| {
                let genre = row.genre.trim();
                CohortRow {
                    name: vec![row.genre.clone()],
                    identity: String::new(),
                    plays: row.play_count,
                    watch_time_secs: row.watch_time_secs,
                    filter: (!genre.is_empty())
                        .then(|| BTreeMap::from([("genre".into(), genre.into())])),
                }
            })
            .collect(),
    }
}

/// Icon for a top title's tiny poster tile (replaces tiny illegible initials).
pub(super) fn top_title_icon(title: &StreamingTitleStat) -> IconName {
    if !title.series_name.trim().is_empty() {
        IconName::Tv
    } else if title.item_type.trim().eq_ignore_ascii_case("audio") {
        IconName::Music
    } else {
        IconName::Film
    }
}

/// Splits a translated " · "-separated meta line into its tokens, so each token can stay
/// unbroken and the line wraps only at the separators (C1).
pub(super) fn meta_separator_tokens(meta: &str) -> Vec<String> {
    meta.split(" · ")
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

/// Granularity-specific "Daily" (R3.8): the shared "Daily" key is schedule wording
/// (fr "Tous les jours"); as a data granularity it reads fr "Quotidien".
pub(super) const GRANULARITY_DAILY_KEY: &str = "Streaming.granularityDaily";

/// Catalog key for the backend's time-series granularity token ("day", "month", …) shown
/// in the "Plays over time" panel meta. Unknown tokens return `None` and fall back to
/// `fmt_label`.
pub(super) fn granularity_label_key(token: &str) -> Option<&'static str> {
    match token.trim().to_ascii_lowercase().as_str() {
        "hour" | "hourly" => Some("Hourly"),
        "day" | "daily" => Some(GRANULARITY_DAILY_KEY),
        "week" | "weekly" => Some("Weekly"),
        "month" | "monthly" => Some("Monthly"),
        _ => None,
    }
}

fn format_count(value: i64, locale: &str) -> String {
    format_library_count(u64::try_from(value).unwrap_or(0), locale)
}

pub(super) fn imported_provenance_label(
    context: af_web_shared::state::AppContext,
    raw: &str,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return tt(context, "Unrecorded");
    }
    let canonical = match trimmed.to_ascii_lowercase().as_str() {
        "tautulli" => Some("Tautulli"),
        "jellystat" => Some("Jellystat"),
        "jellyfin" => Some("Jellyfin"),
        "plex" => Some("Plex"),
        "emby" => Some("Emby"),
        "json" | "json_import" => Some("JSON"),
        _ => None,
    };
    if let Some(name) = canonical {
        return tt(context, name);
    }
    let translated = tt(context, trimmed);
    if translated != trimmed {
        translated
    } else {
        fmt_label(trimmed)
    }
}

pub(super) fn history_analytics_totals(
    plays: &[Point],
    hours: &[Point],
    peaks: &[Point],
) -> Option<(i64, f64, Option<i64>)> {
    if plays.is_empty() && hours.is_empty() && peaks.is_empty() {
        return None;
    }
    let total_plays: i64 = plays
        .iter()
        .filter(|p| p.y.is_finite())
        .map(|p| p.y.max(0.0).round() as i64)
        .sum();
    let total_hours: f64 = hours
        .iter()
        .filter(|p| p.y.is_finite())
        .map(|p| p.y.max(0.0))
        .sum();
    let max_peak = peaks
        .iter()
        .filter(|p| p.y.is_finite())
        .map(|p| p.y.max(0.0).round() as i64)
        .max();
    Some((total_plays, total_hours, max_peak))
}

/// Caveat shown once under the "Cohort drilldowns" head (R3.3; it describes the Libraries
/// and Genres panels).
const COHORT_OVERLAP_HINT: &str =
    "Library and genre labels may overlap; their play counts can exceed the cohort total.";

/// The faint " · " identity line under a cohort row's name. The provider shows as its
/// display label ("Jellyfin"), as the grid and drawer do (R3.5).
pub(super) fn cohort_identity(provider: &str, server_id: &str, id: &str) -> String {
    let provider = provider.trim();
    let provider = if provider.is_empty() {
        String::new()
    } else {
        fmt_label(provider)
    };
    [
        provider,
        server_id.trim().to_string(),
        id.trim().to_string(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

#[component]
fn CohortGroup(
    kind: CohortKind,
    title: &'static str,
    report: ApiResource<Option<DrilldownReport>>,
    query: RwSignal<HistoryQuery>,
) -> impl IntoView {
    let context = app();
    view! {
        <section
            class="af-v2-panel af-v2-panel--pad af-st-cohort-panel min-w-0"
            aria-label=move || tt(context, title)
        >
            <div class="af-v2-panel-head">
                <h4>{move || tt(context, title)}</h4>
            </div>
            <div class="af-v2-scroll af-st-cohort-scroll">
                {move || {
                    let rows = report
                        .data
                        .with(|data| data.as_ref().map(|data| cohort_rows(kind, data)))
                        .unwrap_or_default();
                    rows.into_iter().map(|row| {
                    let CohortRow { name, identity, plays, watch_time_secs, filter: patch } = row;
                    let label = if kind == CohortKind::Clients {
                        name.iter().map(|part| tt(context, part)).collect::<Vec<_>>().join(" · ")
                    } else {
                        name.concat()
                    };
                    let disabled = patch.is_none();
                    view! {
                        <button
                            type="button"
                            class="af-option af-st-cohort-btn"
                            disabled=disabled
                            on:click=move |_| if let Some(patch) = patch.clone() {
                                query.update(|query| {
                                    for (key, value) in patch { query.fields.insert(key, value); }
                                    query.reset();
                                });
                            }
                        >
                            <span class="af-st-cohort-name">
                                {if label.trim().is_empty() { tt(context, "Unrecorded") } else { label }}
                            </span>
                            {(!identity.is_empty()).then(|| view! {
                                <span class="af-st-cohort-meta">{identity}</span>
                            })}
                            <span class="af-st-cohort-meta tabular-nums">
                                {move || {
                                    let locale = af_web_shared::l10n::locale(context);
                                    let count_fmt = format_count(plays, &locale);
                                    tt_with(
                                        context,
                                        "{count} plays · {duration}",
                                        &[
                                            ("count", &count_fmt),
                                            ("duration", &duration(&locale, Some(watch_time_secs as f64))),
                                        ],
                                    )
                                }}
                            </span>
                            {disabled.then(|| view! {
                                <span class="af-st-cohort-warn">
                                    {move || tt(context, "Identity unavailable for filtering")}
                                </span>
                            })}
                            // R3.3: faint trailing drill-in cue; rows that can't filter get none.
                            {(!disabled).then(|| view! {
                                <Icon name=IconName::ChevronRight class="af-st-cohort-chev" />
                            })}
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
    let patterns = use_api_typed_when::<Option<PatternsSummaryReport>>(
        can_read_services,
        Signal::derive(move || patterns_path.clone()),
    );
    let drilldown = use_api_typed_when::<Option<DrilldownReport>>(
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
        let Some(report) = report else {
            plays.set(vec![]);
            hours.set(vec![]);
            peaks.set(vec![]);
            busy.set(false);
            error.set(None);
            return;
        };
        let activity = report.activity.timeseries.iter().filter_map(|row| {
            Some(StreamingSample {
                timestamp_ms: timestamp(&row.bucket_start)?,
                values: BTreeMap::from([
                    ("plays".into(), row.play_count as f64),
                    ("hours".into(), row.watch_time_secs as f64 / 3600.0),
                ]),
            })
        });
        let concurrency = report.concurrency.buckets.iter().filter_map(|row| {
            if !matches!(
                row.status,
                ConcurrencyBucketStatus::Available | ConcurrencyBucketStatus::NoActivity
            ) {
                return None;
            }
            Some(StreamingSample {
                timestamp_ms: timestamp(&row.bucket_start)?,
                values: BTreeMap::from([("peak".into(), row.peak_concurrency? as f64)]),
            })
        });
        let samples = activity.chain(concurrency).collect::<Vec<_>>();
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
        <section class="af-section af-st-history-analytics">
            <div class="af-v2-section-head">
                <div class="af-st-section-title-wrap">
                    <h2>{move || tt(context, "History analytics")}</h2>
                    <span class="af-v2-meta">
                        {move || tt(context, "Complete filtered snapshot")}
                    </span>
                </div>
                <div class="af-v2-tools">
                    <label class="af-v2-select--inline">
                        <span class="af-v2-select-label">{move || tt(context, "Rollup ")}</span>
                        <select
                            class="af-v2-select"
                            prop:value=move || bucket_ms.get().to_string()
                            on:change=move |e| {
                                if let Ok(value) = event_target_value(&e).parse() {
                                    bucket_ms.set(value);
                                }
                            }
                        >
                            <option value="3600000">{move || tt(context, "Hourly")}</option>
                            <option value="86400000">{move || tt(context, GRANULARITY_DAILY_KEY)}</option>
                            <option value="604800000">{move || tt(context, "Weekly")}</option>
                        </select>
                    </label>
                </div>
            </div>
            {move || {
                patterns
                    .error
                    .get()
                    .map(|e| {
                        view! {
                            <div
                                role="alert"
                                class="af-v2-callout af-st-callout-inline"
                                data-tone="bad"
                            >
                                <Icon name=IconName::CircleAlert class="af-st-callout-icon" />
                                <span class="af-st-callout-body">
                                    {move || tt(context, &e.message)}
                                </span>
                            </div>
                        }
                    })
            }}
            {move || {
                error
                    .get()
                    .map(|e| {
                        view! {
                            <div
                                role="alert"
                                class="af-v2-callout af-st-callout-inline"
                                data-tone="bad"
                            >
                                <Icon name=IconName::CircleAlert class="af-st-callout-icon" />
                                <span class="af-st-callout-body">{move || tt(context, &e)}</span>
                            </div>
                        }
                    })
            }}
            <Show when=move || patterns.loading.get() || busy.get()>
                <p role="status" class="af-st-status-note">
                    {move || tt(context, "Aggregating canonical evidence…")}
                </p>
            </Show>
            {move || {
                let totals = plays.with(|p| {
                    hours.with(|h| peaks.with(|pk| history_analytics_totals(p, h, pk)))
                });
                let locale = af_web_shared::l10n::locale(context);
                totals.map(|(total_plays, total_hours, max_peak)| {
                    let plays_fmt = format_library_count(total_plays.max(0) as u64, &locale);
                    let hours_fmt = format_locale_decimal(total_hours, 1, &locale);
                    let peak_fmt = max_peak
                        .map(|v| format_library_count(v.max(0) as u64, &locale))
                        .unwrap_or_else(|| "—".to_string());
                    view! {
                        <div class="af-v2-stats af-st-hist-kpis">
                            <div class="af-v2-panel af-v2-stat">
                                <span class="af-v2-stat-label">
                                    {move || tt(context, "Total confirmed plays")}
                                </span>
                                <span class="af-v2-stat-value tabular-nums">{plays_fmt}</span>
                            </div>
                            <div class="af-v2-panel af-v2-stat">
                                <span class="af-v2-stat-label">
                                    {move || tt(context, "Total watch time")}
                                </span>
                                <span class="af-v2-stat-value tabular-nums">
                                    {hours_fmt}
                                    <span class="af-st-unit-gap">" "</span>
                                    <span class="af-v2-stat-unit">{move || tt(context, "h")}</span>
                                </span>
                            </div>
                            <div class="af-v2-panel af-v2-stat">
                                <span class="af-v2-stat-label">
                                    {move || tt(context, "Max concurrency")}
                                </span>
                                <span class="af-v2-stat-value tabular-nums">{peak_fmt}</span>
                            </div>
                        </div>
                    }
                })
            }}
            <div class="af-st-grid-3">
                <section class="af-v2-panel af-v2-panel--pad af-st-chart-panel">
                    <div class="af-v2-panel-head">
                        <h3>{move || tt(context, "Confirmed plays")}</h3>
                    </div>
                    <AreaChart points=plays label="Confirmed plays per time bucket" height=200.0 />
                </section>
                <section class="af-v2-panel af-v2-panel--pad af-st-chart-panel">
                    <div class="af-v2-panel-head">
                        <h3>{move || tt(context, "Watch duration (hours)")}</h3>
                    </div>
                    <AreaChart
                        points=hours
                        label="Confirmed watch hours per time bucket"
                        height=200.0
                    />
                </section>
                <section class="af-v2-panel af-v2-panel--pad af-st-chart-panel">
                    <div class="af-v2-panel-head">
                        <h3>{move || tt(context, "Peak concurrent streams")}</h3>
                    </div>
                    // B3.2: same flat area fill as "Confirmed plays" and "Watch duration".
                    <AreaChart
                        points=peaks
                        label="Sampled peak concurrency per time bucket"
                        height=200.0
                    />
                </section>
            </div>
            // B3.3: the rollup note lives inside the panel it describes (rollup method,
            // coverage and retention), above the coverage disclosure, not on the canvas.
            <section class="af-v2-panel af-v2-panel--pad af-st-rollup-panel">
                <p class="af-v2-hint af-st-panel-hint">
                    {move || tt(
                        context,
                        "UTC rollups use sums for plays and watch hours, and maximum observed concurrency. Unrecorded sampling intervals are omitted, not treated as zero. Hourly rollups cannot subdivide coarser source buckets.",
                    )}
                </p>
                <details class="af-v2-disclosure af-st-disc-panel af-st-rollup-disc">
                    <summary class="af-disclosure af-st-disc-summary">
                        <Icon name=IconName::ChevronDown class="af-v2-disclosure-chev" />
                        <span>{move || tt(context, "Concurrency coverage and retention limits")}</span>
                    </summary>
                    <pre class="af-v2-code af-code af-st-json-pre">
                        {move || {
                            patterns
                                .data
                                .with(|d| d.as_ref().map(|d| pretty_json(&d.concurrency)))
                        }}
                    </pre>
                </details>
            </section>
            <section
                class="af-st-cohorts"
                aria-label=move || tt(context, "Cohort drilldowns")
            >
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Cohort drilldowns")}</h3>
                    <Show when=move || !drilldown.loading.get() && drilldown.error.with(Option::is_none) && drilldown.data.with(Option::is_some)>
                        <span class="af-v2-meta tabular-nums">
                            {move || {
                                let locale = af_web_shared::l10n::locale(context);
                                drilldown.data.with(|d| {
                                    let (plays, users, items) = d
                                        .as_ref()
                                        .map(|d| {
                                            (
                                                d.cohort_distinct_plays,
                                                d.cohort_distinct_users,
                                                d.cohort_distinct_items,
                                            )
                                        })
                                        .unwrap_or_default();
                                    let plays = format_count(plays, &locale);
                                    let users = format_count(users, &locale);
                                    let items = format_count(items, &locale);
                                    tt_with(
                                        context,
                                        "{plays} distinct plays · {users} users · {items} items",
                                        &[("plays", &plays), ("users", &users), ("items", &items)],
                                    )
                                })
                            }}
                        </span>
                    </Show>
                </div>
                {move || drilldown.error.get().map(|error| view! {
                    <div
                        role="alert"
                        class="af-v2-callout af-st-callout-inline"
                        data-tone="bad"
                    >
                        <Icon name=IconName::CircleAlert class="af-st-callout-icon" />
                        <span class="af-st-callout-body">{move || tt(context, &error.message)}</span>
                    </div>
                })}
                // R3.3: the overlap caveat appears once, under the section head.
                <Show when=move || !drilldown.loading.get() && drilldown.error.with(Option::is_none) && drilldown.data.with(Option::is_some)>
                    <p class="af-v2-hint af-st-cohorts-hint">
                        {move || tt(context, COHORT_OVERLAP_HINT)}
                    </p>
                </Show>
                <Show when=move || drilldown.loading.get()>
                    <p role="status" class="af-st-status-note">
                        {move || tt(context, "Loading cohort report…")}
                    </p>
                </Show>
                <Show when=move || !drilldown.loading.get() && drilldown.error.with(Option::is_none) && drilldown.data.with(Option::is_some)>
                    <div class="af-st-grid-3 af-st-cohorts-grid">
                        <CohortGroup kind=CohortKind::Users title="Viewers" report=drilldown query />
                        <CohortGroup kind=CohortKind::Clients title="Clients and devices" report=drilldown query />
                        <CohortGroup kind=CohortKind::Items title="Media items" report=drilldown query />
                        <CohortGroup kind=CohortKind::Libraries title="Libraries" report=drilldown query />
                        <CohortGroup kind=CohortKind::Genres title="Genres" report=drilldown query />
                    </div>
                </Show>
            </section>
        </section>
    }
}

pub(super) fn stream_type_bar_segments(
    rows: &[(&'static str, i64, f64)],
) -> Vec<(&'static str, f64, &'static str)> {
    let mut total = 0.0_f64;
    let mut segments = Vec::new();
    for &(label, _count, pct) in rows {
        if total >= 100.0 {
            break;
        }
        let clamped = if pct.is_finite() { pct.max(0.0) } else { 0.0 };
        let width = clamped.min(100.0 - total);
        if width > 0.0 {
            let tone = super::live::play_method_tone(super::live::play_method_token(label))
                .unwrap_or("muted");
            segments.push((label, width, tone));
            total += width;
        }
    }
    // Keep the stacked bar proportional when reported shares sum to less than 100%,
    // ignoring sub-0.15% rounding drift across three 1-decimal percentages.
    if total > 0.0 && (100.0 - total) > 0.15 {
        segments.push(("Other", 100.0 - total, "muted"));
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
            video_total = video_total.saturating_add(i64::from(row.count.max(0)));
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
        let total_count: i64 = out.iter().map(|entry| i64::from(entry.count.max(0))).sum();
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
    transcode_count: i32,
    hw_rows: &[BreakdownEntry],
) -> i64 {
    if transcode_count > 0 {
        i64::from(transcode_count)
    } else {
        hw_rows.iter().map(|row| i64::from(row.count.max(0))).sum()
    }
}

pub(super) fn breakdown_progress_class(label: &str) -> &'static str {
    if label.trim() == "Unknown" {
        "af-st-dist-progress af-st-dist-progress--muted"
    } else {
        "af-st-dist-progress"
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
            class="af-v2-panel af-v2-panel--pad af-st-dist-panel min-w-0"
            aria-label=move || tt(context, title)
        >
            <div class="af-v2-panel-head">
                <h3>{move || tt(context, title)}</h3>
                {subtitle.filter(|s| !s.is_empty()).map(|sub| view! {
                    <span class="af-v2-meta tabular-nums">{sub}</span>
                })}
            </div>
            {if total_rows == 0 {
                view! {
                    <p class="af-st-empty-note">
                        {move || tt(context, "No matching telemetry in this window.")}
                    </p>
                }
                .into_any()
            } else {
                view! {
                    <ul class="af-st-dist-list">
                        {
                            let locale = af_web_shared::l10n::locale(context);
                            rows
                                .into_iter()
                                .take(6)
                                .map(|row| {
                                    let label = if row.label.trim().is_empty() {
                                        "Unknown".to_string()
                                    } else {
                                        row.label.clone()
                                    };
                                    let is_unknown = label == "Unknown";
                                    let label_class = if is_unknown {
                                        "af-st-dist-label af-st-dist-label--muted"
                                    } else {
                                        "af-st-dist-label"
                                    };
                                    let progress_class = breakdown_progress_class(&label);
                                    let tone = is_unknown.then_some("muted");
                                    let clamped_pct = if row.pct.is_finite() {
                                        row.pct.clamp(0.0, 100.0)
                                    } else {
                                        0.0
                                    };
                                    let pct_text = format!(
                                        "{}%",
                                        format_locale_decimal(clamped_pct, 1, &locale)
                                    );
                                    let count_text =
                                        format_library_count(row.count.max(0) as u64, &locale);
                                    let aria_label_text = label.clone();
                                    view! {
                                        <li class="af-st-dist-row">
                                            <div class="af-st-dist-row-head">
                                                <span class=label_class>
                                                    {tt(context, &label)}
                                                </span>
                                                <span class="af-st-dist-val tabular-nums">
                                                    <b>{count_text}</b>
                                                    <span class="af-v2-sep" aria-hidden="true">
                                                        "·"
                                                    </span>
                                                    <span>{pct_text}</span>
                                                </span>
                                            </div>
                                            <progress
                                                class=progress_class
                                                data-tone=tone
                                                max="100"
                                                value=format!("{clamped_pct:.1}")
                                                aria-label=move || tt(context, &aria_label_text)
                                            ></progress>
                                        </li>
                                    }
                                })
                                .collect_view()
                        }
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
    context: af_web_shared::state::AppContext,
    unique_users: i32,
    unique_titles: i32,
    avg_completion_pct: f64,
) -> Vec<String> {
    let locale = af_web_shared::l10n::locale(context);
    let users_fmt = format_library_count(unique_users.max(0) as u64, &locale);
    let titles_fmt = format_library_count(unique_titles.max(0) as u64, &locale);
    let mut tokens = vec![
        tt_with(context, "{count} viewers", &[("count", &users_fmt)]),
        tt_with(context, "{count} titles", &[("count", &titles_fmt)]),
    ];
    if avg_completion_pct.is_finite() && avg_completion_pct > 0.0 {
        let pct_fmt = format_locale_decimal(avg_completion_pct, 1, &locale);
        tokens.push(tt_with(
            context,
            "{pct}% avg completion",
            &[("pct", &pct_fmt)],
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
        <section class="af-section af-st-trends">
            <div class="af-v2-section-head">
                <h2>{move || tt(context, "Distribution & Trends")}</h2>
                <div class="af-v2-tools">
                    {children()}
                </div>
            </div>
            <div class="af-st-trends-body">
                {move || {
                    let locale = af_web_shared::l10n::locale(context);
                    let (
                        total_plays,
                        total_watch_time_secs,
                        total_data_used_bytes,
                        peak_bandwidth_mbps,
                        unique_users,
                        unique_titles,
                        avg_comp,
                        stream_rows,
                    ) = analytics.with(|a| {
                        (
                            a.total_plays,
                            a.total_watch_time_secs,
                            a.total_data_used_bytes,
                            a.peak_bandwidth_mbps,
                            a.unique_users,
                            a.unique_titles,
                            a.avg_completion_pct,
                            stream_type_rows(&a.stream_types, a.total_plays),
                        )
                    });
                    let plays_text = format_library_count(total_plays.max(0) as u64, &locale);
                    let watch_text = duration(&locale, Some(total_watch_time_secs.max(0) as f64));
                    let data_text =
                        af_web_shared::forms::bytes(total_data_used_bytes.max(0) as f64);
                    let bw_num = format_locale_decimal(peak_bandwidth_mbps, 1, &locale);
                    let stream_segments = stream_type_bar_segments(&stream_rows);
                    let method_meta = playback_method_meta_tokens(
                        context,
                        unique_users,
                        unique_titles,
                        avg_comp,
                    );
                    let viewers_titles: Vec<String> = method_meta.iter().take(2).cloned().collect();
                    let completion_token: Option<String> = method_meta.get(2).cloned();
                    let total_plays_label = tt_with(
                        context,
                        "{count} plays",
                        &[("count", &plays_text)],
                    );
                    view! {
                        <div class="af-st-trends-top">
                            <div class="af-v2-stats af-st-trends-kpis">
                                <div class="af-v2-panel af-v2-stat">
                                    <span class="af-v2-stat-label">
                                        {move || tt(context, "Total plays")}
                                    </span>
                                    <span class="af-v2-stat-value tabular-nums">{plays_text}</span>
                                    <span class="af-v2-stat-sub tabular-nums">
                                        {viewers_titles
                                            .into_iter()
                                            .enumerate()
                                            .map(|(idx, token)| view! {
                                                {(idx > 0).then(|| view! {
                                                    <span class="af-v2-sep" aria-hidden="true">
                                                        "·"
                                                    </span>
                                                })}
                                                <span>{token}</span>
                                            })
                                            .collect_view()}
                                    </span>
                                </div>
                                <div class="af-v2-panel af-v2-stat">
                                    <span class="af-v2-stat-label">
                                        {move || tt(context, "Watch time")}
                                    </span>
                                    <span class="af-v2-stat-value tabular-nums">
                                        {super::live::render_stat_segments(&watch_text)}
                                    </span>
                                    {completion_token.map(|token| view! {
                                        <span class="af-v2-stat-sub tabular-nums">{token}</span>
                                    })}
                                </div>
                                <div class="af-v2-panel af-v2-stat">
                                    <span class="af-v2-stat-label">
                                        {move || tt(context, "Data transferred")}
                                    </span>
                                    <span class="af-v2-stat-value tabular-nums">
                                        {super::live::render_stat_segments(&data_text)}
                                    </span>
                                </div>
                                <div class="af-v2-panel af-v2-stat">
                                    <span class="af-v2-stat-label">
                                        {move || tt(context, "Peak bandwidth")}
                                    </span>
                                    <span class="af-v2-stat-value tabular-nums">
                                        {bw_num}
                                        <span class="af-st-unit-gap">" "</span>
                                        <span class="af-v2-stat-unit">
                                            {move || tt(context, "Mbps")}
                                        </span>
                                    </span>
                                </div>
                            </div>

                            <section
                                class="af-v2-panel af-v2-panel--pad af-st-method-panel min-w-0"
                                aria-label=move || tt(context, "Playback method breakdown")
                            >
                                <div class="af-v2-panel-head">
                                    <h3>{move || tt(context, "Playback method breakdown")}</h3>
                                    <span class="af-v2-meta tabular-nums">
                                        {total_plays_label}
                                    </span>
                                </div>
                                <div
                                    class="af-v2-stack af-v2-stack--lg af-st-trend-stack"
                                    role="img"
                                    aria-label=move || tt(context, "Playback method breakdown")
                                >
                                    {stream_segments
                                        .into_iter()
                                        .map(|(_, width, tone)| {
                                            view! {
                                                <span
                                                    class="af-v2-stack-seg"
                                                    data-tone=tone
                                                    style:flex-grow=format!("{width:.2}")
                                                ></span>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <div class="af-v2-legend af-st-method-legend">
                                    {stream_rows
                                        .into_iter()
                                        .map(|(label, count, pct)| {
                                            let tone = super::live::play_method_tone(
                                                super::live::play_method_token(label),
                                            )
                                            .unwrap_or("muted");
                                            let count_fmt =
                                                format_library_count(count.max(0) as u64, &locale);
                                            let pct_fmt =
                                                format_locale_decimal(pct, 1, &locale);
                                            view! {
                                                <span class="af-st-method-legend-item">
                                                    <span
                                                        class="af-v2-dot"
                                                        data-tone=tone
                                                        aria-hidden="true"
                                                    ></span>
                                                    <span>
                                                        {format!("{} ", tt(context, label))}
                                                        <b class="tabular-nums">{count_fmt}</b>
                                                        <span class="af-v2-sep" aria-hidden="true">
                                                            "·"
                                                        </span>
                                                        <span class="tabular-nums">
                                                            {format!("{pct_fmt}%")}
                                                        </span>
                                                    </span>
                                                </span>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            </section>
                        </div>
                    }
                }}

                <Show when=move || has_charts.get()>
                    <div class="af-st-grid-2e">
                        <section class="af-v2-panel af-v2-panel--pad af-st-chart-panel">
                            <div class="af-v2-panel-head">
                                <h3>{move || tt(context, "Plays over time")}</h3>
                                {move || {
                                    let granularity = analytics.with(|a| {
                                        let raw = a.time_series_granularity.trim();
                                        if raw.is_empty() {
                                            String::new()
                                        } else if let Some(key) = granularity_label_key(raw) {
                                            tt(context, key)
                                        } else {
                                            fmt_label(raw)
                                        }
                                    });
                                    (!granularity.is_empty()).then(|| view! {
                                        <span class="af-v2-meta">{granularity}</span>
                                    })
                                }}
                            </div>
                            <AreaChart
                                points=play_points
                                label="Plays over time"
                                primary_label="Plays"
                                value_format=ChartValueFormat::Count
                                time_format=ChartTimeFormat::Date
                                height=200.0
                            />
                        </section>
                        <section class="af-v2-panel af-v2-panel--pad af-st-chart-panel">
                            <div class="af-v2-panel-head">
                                <h3>{move || tt(context, "Peak bandwidth (Mbps)")}</h3>
                            </div>
                            <AreaChart
                                points=bw_points
                                label="Peak bandwidth (Mbps)"
                                primary_label="Peak bandwidth"
                                value_format=ChartValueFormat::Mbps
                                time_format=ChartTimeFormat::Date
                                height=200.0
                            />
                        </section>
                    </div>
                </Show>

                {move || {
                    let locale = af_web_shared::l10n::locale(context);
                    let (
                        media_rows,
                        res_rows,
                        codec_rows,
                        audio_rows,
                        client_rows,
                        hw_rows,
                        transcode_count,
                    ) = analytics.with(|a| {
                        (
                            a.media_type_breakdown.clone(),
                            a.resolution_breakdown.clone(),
                            a.codec_breakdown.clone(),
                            a.audio_codec_breakdown.clone(),
                            a.client_breakdown.clone(),
                            a.hw_accel_breakdown.clone(),
                            a.stream_types.transcode_count,
                        )
                    });
                    let video_codec_subtitle =
                        video_codec_breakdown_subtitle_total(&codec_rows).map(|count| {
                            let count_fmt = format_library_count(count.max(0) as u64, &locale);
                            tt_with(
                                context,
                                "of {count} video plays",
                                &[("count", &count_fmt)],
                            )
                        });
                    let has_extra_breakdowns =
                        !audio_rows.is_empty() || !client_rows.is_empty() || !hw_rows.is_empty();
                    let hw_total = transcode_acceleration_total(transcode_count, &hw_rows);
                    let hw_subtitle = (!hw_rows.is_empty() && hw_total > 0).then(|| {
                        let count_fmt = format_library_count(hw_total.max(0) as u64, &locale);
                        tt_with(
                            context,
                            "of {count} transcodes",
                            &[("count", &count_fmt)],
                        )
                    });
                    view! {
                        <div class="af-st-grid-3">
                            <BreakdownList title="Media format distribution" rows=media_rows />
                            <BreakdownList
                                title="Resolution distribution"
                                rows=res_rows
                                normalizer=BreakdownNormalizer::Resolution
                            />
                            <BreakdownList
                                title="Source video codec"
                                rows=codec_rows
                                normalizer=BreakdownNormalizer::VideoCodec
                                subtitle=video_codec_subtitle.unwrap_or_default()
                            />
                            {has_extra_breakdowns.then(|| view! {
                                <BreakdownList
                                    title="Audio codec distribution"
                                    rows=audio_rows
                                    normalizer=BreakdownNormalizer::Codec
                                />
                                <BreakdownList title="Client distribution" rows=client_rows />
                                <BreakdownList
                                    title="Transcode acceleration"
                                    rows=hw_rows
                                    normalizer=BreakdownNormalizer::HwAccel
                                    subtitle=hw_subtitle.unwrap_or_default()
                                />
                            })}
                        </div>
                    }
                }}

                {move || {
                    let (top_users, top_titles) =
                        analytics.with(|a| (a.top_users.clone(), a.top_titles.clone()));
                    let locale = af_web_shared::l10n::locale(context);
                    (!top_users.is_empty() || !top_titles.is_empty()).then(|| {
                        view! {
                            <div class="af-st-grid-2e">
                                <section
                                    class="af-v2-panel af-v2-panel--pad af-st-rank-panel min-w-0"
                                    aria-label=move || tt(context, "Top watchers")
                                >
                                    <div class="af-v2-panel-head">
                                        <h3>{move || tt(context, "Top watchers")}</h3>
                                        <span class="af-v2-meta">{move || tt(context, "By plays")}</span>
                                    </div>
                                    {if top_users.is_empty() {
                                        view! {
                                            <p class="af-st-empty-note">
                                                {move || tt(context, "No matching telemetry in this window.")}
                                            </p>
                                        }
                                        .into_any()
                                    } else {
                                        view! {
                                            <ol class="af-st-rank-list">
                                                {top_users
                                                    .iter()
                                                    .take(5)
                                                    .enumerate()
                                                    .map(|(idx, u)| {
                                                        let trimmed_name = u.user_name.trim();
                                                        let (name, initial) =
                                                            if trimmed_name.is_empty() {
                                                                (
                                                                    tt(context, "Unknown"),
                                                                    super::live::avatar_initial(""),
                                                                )
                                                            } else {
                                                                (
                                                                    trimmed_name.to_string(),
                                                                    super::live::avatar_initial(
                                                                        trimmed_name,
                                                                    ),
                                                                )
                                                            };
                                                        let plays_count = format_library_count(
                                                            u.total_plays.max(0) as u64,
                                                            &locale,
                                                        );
                                                        let plays_tok = tt_with(
                                                            context,
                                                            "{count} plays",
                                                            &[("count", &plays_count)],
                                                        );
                                                        let watch = duration(&locale, Some(u.total_watch_secs.max(0) as f64));
                                                        let data = af_web_shared::forms::bytes(u.total_data_bytes.max(0) as f64);
                                                        view! {
                                                            <li class="af-st-rank-row">
                                                                <span class="af-st-rank-num tabular-nums">
                                                                    {idx + 1}
                                                                </span>
                                                                <span class="af-st-rank-who min-w-0">
                                                                    <span
                                                                        class="af-v2-avatar af-v2-avatar--md"
                                                                        aria-hidden="true"
                                                                    >
                                                                        {initial}
                                                                    </span>
                                                                    <span class="af-st-rank-name">{name}</span>
                                                                </span>
                                                                <span class="af-st-rank-val tabular-nums">
                                                                    <span class="af-st-rank-plays">
                                                                        {plays_tok}
                                                                    </span>
                                                                    <span class="af-v2-sep" aria-hidden="true">
                                                                        "·"
                                                                    </span>
                                                                    <span>{watch}</span>
                                                                    <span class="af-v2-sep" aria-hidden="true">
                                                                        "·"
                                                                    </span>
                                                                    <span>{data}</span>
                                                                </span>
                                                            </li>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </ol>
                                        }
                                        .into_any()
                                    }}
                                </section>
                                <section
                                    class="af-v2-panel af-v2-panel--pad af-st-rank-panel min-w-0"
                                    aria-label=move || tt(context, "Top titles")
                                >
                                    <div class="af-v2-panel-head">
                                        <h3>{move || tt(context, "Top titles")}</h3>
                                        <span class="af-v2-meta">{move || tt(context, "By plays")}</span>
                                    </div>
                                    {if top_titles.is_empty() {
                                        view! {
                                            <p class="af-st-empty-note">
                                                {move || tt(context, "No matching telemetry in this window.")}
                                            </p>
                                        }
                                        .into_any()
                                    } else {
                                        view! {
                                            <ol class="af-st-rank-list">
                                                {top_titles
                                                    .iter()
                                                    .take(5)
                                                    .enumerate()
                                                    .map(|(idx, t)| {
                                                        let unknown = tt(context, "Unknown");
                                                        let (title_text, format_tokens) = format_top_title_tokens(t, &unknown);
                                                        let thumb_icon = top_title_icon(t);
                                                        let plays_count = format_library_count(
                                                            t.total_plays.max(0) as u64,
                                                            &locale,
                                                        );
                                                        let plays_tok = tt_with(
                                                            context,
                                                            "{count} plays",
                                                            &[("count", &plays_count)],
                                                        );
                                                        let data = af_web_shared::forms::bytes(t.total_data_bytes.max(0) as f64);
                                                        view! {
                                                            <li class="af-st-rank-row">
                                                                <span class="af-st-rank-num tabular-nums">
                                                                    {idx + 1}
                                                                </span>
                                                                <span class="af-st-rank-who min-w-0">
                                                                    <span
                                                                        class="af-st-rank-mini"
                                                                        aria-hidden="true"
                                                                    >
                                                                        <Icon
                                                                            name=thumb_icon
                                                                            class="af-st-rank-mini-icon"
                                                                        />
                                                                    </span>
                                                                    <span class="af-st-rank-title-wrap min-w-0">
                                                                        <span class="af-st-rank-name">
                                                                            {title_text}
                                                                        </span>
                                                                        {(!format_tokens.is_empty()).then(|| view! {
                                                                            <span class="af-st-rank-sub">
                                                                                {format_tokens
                                                                                    .into_iter()
                                                                                    .enumerate()
                                                                                    .map(|(tok_idx, token)| view! {
                                                                                        {(tok_idx > 0).then(|| view! {
                                                                                            <span class="af-v2-sep" aria-hidden="true">
                                                                                                "·"
                                                                                            </span>
                                                                                        })}
                                                                                        <span>{token}</span>
                                                                                    })
                                                                                    .collect_view()}
                                                                            </span>
                                                                        })}
                                                                    </span>
                                                                </span>
                                                                <span class="af-st-rank-val tabular-nums">
                                                                    <span class="af-st-rank-plays">
                                                                        {plays_tok}
                                                                    </span>
                                                                    <span class="af-v2-sep" aria-hidden="true">
                                                                        "·"
                                                                    </span>
                                                                    <span>{data}</span>
                                                                </span>
                                                            </li>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </ol>
                                        }
                                        .into_any()
                                    }}
                                </section>
                            </div>
                        }
                    })
                }}
            </div>
        </section>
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
        <section class="af-section af-st-imported">
            <div class="af-v2-section-head">
                <h2>{move || tt(context, "Imported history estimates")}</h2>
                <div class="af-v2-tools">
                    <label class="af-v2-select--inline">
                        <span class="af-v2-select-label">
                            {move || tt(context, "Estimate window ")}
                        </span>
                        <select
                            class="af-v2-select"
                            prop:value=move || window.get()
                            on:change=move |e| window.set(event_target_value(&e))
                        >
                            <option value="7">{move || tt(context, "7 days")}</option>
                            <option value="30">{move || tt(context, "30 days")}</option>
                            <option value="90">{move || tt(context, "90 days")}</option>
                            <option value="all">{move || tt(context, "All time")}</option>
                        </select>
                    </label>
                </div>
            </div>
            <div class="af-v2-panel af-v2-panel--pad af-st-imported-panel">
                <div class="af-v2-callout af-st-callout-inline" data-tone="warn">
                    <Icon name=IconName::CircleAlert class="af-st-callout-icon" />
                    <p class="af-st-callout-body">
                        {move || tt(
                            context,
                            "Item runtimes and legacy estimates are shown separately. They are not confirmed elapsed watch time and must not be added together.",
                        )}
                    </p>
                </div>
                <div class="af-st-estimates-list empty:hidden">
                    {move || {
                        estimates
                            .get()
                            .into_iter()
                            .map(|estimate| {
                                let points = estimate.time_series.iter().filter_map(|row| Some(Point {
                                    x: timestamp(&row.date)? as f64,
                                    y: row.watch_time_secs as f64 / 3600.0,
                                })).collect::<Vec<_>>();
                                view! {
                                    <section class="af-st-imported-chart af-st-chart-panel">
                                        <div class="af-v2-panel-head">
                                            <h3>{move || imported_provenance_label(context, &estimate.provenance)}</h3>
                                            // C1: on phones B1.1 drops this meta under the title; each
                                            // token stays whole so it wraps only at the " · " separators.
                                            // R3.4: each "·" stays inside the nowrap span of the token
                                            // before it, so a wrapped line never starts with "·" and the
                                            // text content still reads "a · b · c".
                                            <span class="af-v2-meta tabular-nums">
                                                {move || {
                                                    let locale = af_web_shared::l10n::locale(context);
                                                    let records = format_count(estimate.records, &locale);
                                                    let undated =
                                                        format_count(estimate.undated_records, &locale);
                                                    let meta = tt_with(
                                                        context,
                                                        "{records} records · {estimated} estimated · {undated} undated",
                                                        &[
                                                            ("records", &records),
                                                            ("estimated", &duration(&locale, Some(estimate.reported_watch_time_secs as f64))),
                                                            ("undated", &undated),
                                                        ],
                                                    );
                                                    let tokens = meta_separator_tokens(&meta);
                                                    let last = tokens.len().saturating_sub(1);
                                                    tokens
                                                        .into_iter()
                                                        .enumerate()
                                                        .map(|(idx, token)| {
                                                            let more = idx < last;
                                                            view! {
                                                                <span class="af-st-meta-token">
                                                                    {token}
                                                                    {more.then_some(" ·")}
                                                                </span>
                                                                {more.then_some(" ")}
                                                            }
                                                        })
                                                        .collect_view()
                                                }}
                                            </span>
                                        </div>
                                        <AreaChart
                                            points=Signal::stored(points)
                                            label="Imported estimated watch hours by stored UTC date"
                                            height=200.0
                                        />
                                    </section>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cohort_rows_link_only_when_the_filter_selects_that_row_alone() {
        let report: DrilldownReport = serde_json::from_value(serde_json::json!({
            "users": [
                { "provider": "jellyfin", "serverId": "jf-1", "userId": "u1", "userName": "Ada", "playCount": 3, "watchTimeSecs": 60 },
                { "provider": "jellyfin", "serverId": "", "userId": "u2", "userName": "Bob" },
            ],
            "clients": [
                { "clientName": "Web", "deviceName": "" },
                { "clientName": "Roku", "deviceName": "Den" },
                { "clientName": "roku", "deviceName": "den" },
            ],
            "items": [{ "provider": "plex", "serverId": "px-1", "itemId": "i1", "itemName": "Pilot" }],
            "libraries": [{ "provider": "plex", "serverId": "px-1", "libraryId": "l1", "libraryName": "Shows" }],
            "genres": [{ "genre": "Drama" }, { "genre": " " }],
        }))
        .unwrap();
        let filters = |kind| -> Vec<Option<BTreeMap<String, String>>> {
            cohort_rows(kind, &report)
                .into_iter()
                .map(|row| row.filter)
                .collect()
        };
        let filter = |fields: &[(&str, &str)]| {
            Some(
                fields
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect(),
            )
        };
        assert_eq!(
            filters(CohortKind::Users),
            [
                filter(&[
                    ("provider", "jellyfin"),
                    ("serverId", "jf-1"),
                    ("userId", "u1")
                ]),
                None,
            ]
        );
        assert_eq!(
            filters(CohortKind::Clients),
            [
                filter(&[("client", "Web"), ("device", "Unknown")]),
                None,
                None
            ]
        );
        assert_eq!(
            filters(CohortKind::Items),
            [filter(&[
                ("provider", "plex"),
                ("serverId", "px-1"),
                ("itemId", "i1")
            ])]
        );
        assert_eq!(
            filters(CohortKind::Libraries),
            [filter(&[
                ("provider", "plex"),
                ("serverId", "px-1"),
                ("libraryId", "l1")
            ])]
        );
        assert_eq!(
            filters(CohortKind::Genres),
            [filter(&[("genre", "Drama")]), None]
        );

        let user = &cohort_rows(CohortKind::Users, &report)[0];
        assert_eq!((user.plays, user.watch_time_secs), (3, 60));
        assert_eq!(user.name, ["Ada"]);
    }
}
