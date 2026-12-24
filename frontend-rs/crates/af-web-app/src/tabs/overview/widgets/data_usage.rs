//! Data usage history: daily network transfer from persisted host counters.
use super::app_usage::AppNetworkUsage;
use crate::state::{app, use_api_typed};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_core::charts::{ChartTimeFormat, ChartValueFormat};
use af_web_core::models::TransferHistory;
use af_web_ui::{AreaChart, Icon, IconName};
use leptos::prelude::*;

fn data_usage_window_label(days: u32) -> &'static str {
    match days {
        7 => "7d",
        90 => "90d",
        _ => "30d",
    }
}

#[component]
pub(in crate::tabs::overview) fn DataUsageHistory() -> impl IntoView {
    let context = app();
    let days = RwSignal::new(30u32);
    // Uses the signed-in auth history endpoint with server-side daily_transfer
    // aggregation so 7/30/90-day coverage is never truncated by raw row caps.
    let history = use_api_typed::<TransferHistory>(Signal::derive(move || {
        context.history_revision.track();
        daily_transfer_history_url(days.get())
    }));
    let summary = Memo::new(move |_| history.data.with(daily_usage));
    let series = Memo::new(move |_| summary.with(DailyUsageSummary::chart_series));
    let download_points = Signal::derive(move || series.with(|(d, _)| d.clone()));
    let upload_points = Signal::derive(move || series.with(|(_, u)| u.clone()));
    let gap = Signal::derive(|| Some(DAILY_GAP_THRESHOLD_MS));

    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-usage">
            <div class="af-v2-panel-head">
                <h3>{move || tt(context, "Overview.dataUsageHistory")}</h3>
                <div class="af-v2-tools">
                    <div
                        role="group"
                        aria-label=move || tt(context, "History Range Selection")
                        class="af-v2-seg"
                    >
                        {[(7u32, "7d"), (30u32, "30d"), (90u32, "90d")]
                            .into_iter()
                            .map(|(option, label)| {
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || (days.get() == option).to_string()
                                        data-testid=format!("data-usage-window-{label}")
                                        on:click=move |_| days.set(option)
                                    >
                                        {move || tt(context, label)}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>
            </div>
            <p class="af-v2-panel-lede">
                {move || tt(
                    context,
                    "Daily network transfer from persisted host counters. Unobserved days remain distinct from zero-transfer days.",
                )}
            </p>
            <div class="af-ov-chart-top">
                <div class="af-v2-legend">
                    <span>
                        <span class="af-v2-swatch" aria-hidden="true"></span>
                        {move || tt(context, "Downloaded")}
                    </span>
                    <span>
                        <span class="af-v2-swatch af-v2-swatch--two" aria-hidden="true"></span>
                        {move || tt(context, "Uploaded")}
                    </span>
                </div>
                <p class="af-ov-chart-cov tabular-nums">
                    {move || {
                        let observed = summary.with(|s| s.days.len());
                        let total_days = days.get() as usize;
                        let base = tt_with(
                            context,
                            "Coverage: {observed} of {days} days observed",
                            &[
                                ("observed", &observed.to_string()),
                                ("days", &total_days.to_string()),
                            ],
                        );
                        if observed > 0 && observed < total_days {
                            format!("{base} · {}", tt(context, "Partial coverage"))
                        } else {
                            base
                        }
                    }}
                </p>
            </div>
            <Show when=move || history.error.get().is_some()>
                <div role="alert" class="af-v2-callout af-ov-inline-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>{move || tt(context, "Failed to load transfer history.")}</span>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        on:click=move |_| history.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </div>
            </Show>
            <Show when=move || history.loading.get() && summary.with(|s| s.days.is_empty())>
                <p role="status" class="af-ov-empty-note">
                    {move || tt(context, "Loading selected history window…")}
                </p>
            </Show>
            <Show when=move || !history.loading.get() && history.error.get().is_none() && summary.with(|s| s.days.is_empty())>
                <p role="note" class="af-ov-empty-note">
                    {move || tt(context, "No bandwidth observations for this window; no zero-valued days are inferred.")}
                </p>
            </Show>
            <Show when=move || summary.with(|s| !s.days.is_empty())>
                <Show
                    when=move || summary.with(DailyUsageSummary::has_measured_interval)
                    fallback=move || view! {
                        <p role="note" class="af-ov-empty-note">
                            {move || tt(context, "Only single-point observations recorded; waiting for a second sample to measure transfer deltas.")}
                        </p>
                    }
                >
                    <div class="af-ov-chart">
                        <AreaChart
                            points=download_points
                            secondary=upload_points
                            label="Daily download and upload transfer volume"
                            primary_label="Downloaded"
                            secondary_label="Uploaded"
                            stroke="var(--af-v2-accent)"
                            fill="var(--af-v2-area-1)"
                            secondary_stroke="var(--af-v2-series-2)"
                            secondary_fill="var(--af-v2-area-2)"
                            value_format=ChartValueFormat::Bytes
                            time_format=ChartTimeFormat::Date
                            gap_threshold_x=gap
                            show_dots=false
                            height=210.0
                            compact_insets=true
                        />
                    </div>
                </Show>
            </Show>
            <div class="af-ov-totals">
                <div class="af-v2-tile af-ov-total">
                    <p class="af-ov-total-k">
                        <Icon name=IconName::Download />
                        <span>
                            {move || tt_with(
                                context,
                                "Downloaded ({days})",
                                &[("days", &tt(context, data_usage_window_label(days.get())))],
                            )}
                        </span>
                    </p>
                    <p class="af-ov-total-v tabular-nums">
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            bytes(&locale, summary.with(DailyUsageSummary::total_downloaded))
                        }}
                    </p>
                </div>
                <div class="af-v2-tile af-ov-total">
                    <p class="af-ov-total-k">
                        <Icon name=IconName::Upload />
                        <span>
                            {move || tt_with(
                                context,
                                "Uploaded ({days})",
                                &[("days", &tt(context, data_usage_window_label(days.get())))],
                            )}
                        </span>
                    </p>
                    <p class="af-ov-total-v tabular-nums">
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            bytes(&locale, summary.with(DailyUsageSummary::total_uploaded))
                        }}
                    </p>
                </div>
            </div>
            <AppNetworkUsage days />
            <p role="note" class="af-ov-usage-note">
                {move || {
                    let mut note = tt(
                        context,
                        "Counter deltas are assigned to the UTC day of the ending sample; sparse intervals may span days.",
                    );
                    // Noon UTC keeps the calendar day in every local time zone.
                    let overcounted = summary
                        .with(|s| s.overcounted_through.clone())
                        .and_then(|date| af_web_core::charts::parse_utc_timestamp_str_ms(&date))
                        .map(|midnight| midnight + 43_200_000.0);
                    if let Some(at) = overcounted {
                        let locale = crate::tabs::l10n::locale(context);
                        let date = af_web_core::format::format_date_ms(at, &locale);
                        note.push(' ');
                        note.push_str(&tt_with(
                            context,
                            "Totals up to {date} also counted VPN and container traffic, so they can be too high.",
                            &[("date", &date)],
                        ));
                    }
                    let resets = summary.with(|s| s.counter_resets);
                    if resets > 0 {
                        note.push(' ');
                        note.push_str(&tt_with(
                            context,
                            "{count} counter resets detected; only post-reset values are counted.",
                            &[("count", &resets.to_string())],
                        ));
                    }
                    let ignored = summary.with(|s| s.invalid_samples + s.conflicting_samples);
                    if ignored > 0 {
                        note.push(' ');
                        note.push_str(&tt_with(
                            context,
                            "{count} invalid or conflicting samples ignored.",
                            &[("count", &ignored.to_string())],
                        ));
                    }
                    note
                }}
            </p>
        </section>
    }
}
