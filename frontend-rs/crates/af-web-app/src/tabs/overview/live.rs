//! Live telemetry history chart: window and series selectors, coverage summary, retry.
use super::telemetry::*;
use crate::state::{app, ApiResource};
use crate::tabs::l10n::{tt, tt_with};
use af_web_core::charts::{format_duration_span, lttb, ChartValueFormat, Point};
use af_web_ui::{AreaChart, Icon, IconName};
use leptos::prelude::*;

const SERIES_OPTIONS: [(&str, &str); 8] = [
    ("cpu", "CPU %"),
    ("memory", "Memory %"),
    ("network", "Network RX / TX"),
    ("disk", "Disk Read / Write"),
    ("rx", "Network RX"),
    ("tx", "Network TX"),
    ("read", "Disk Read"),
    ("write", "Disk Write"),
];

fn series_labels(series: &str) -> (&'static str, &'static str) {
    match series {
        "memory" => ("Memory %", ""),
        "network" => ("Network RX", "Network TX"),
        "rx" => ("Network RX", ""),
        "tx" => ("Network TX", ""),
        "disk" => ("Disk Read", "Disk Write"),
        "read" => ("Disk Read", ""),
        "write" => ("Disk Write", ""),
        _ => ("CPU %", ""),
    }
}

fn series_value_format(series: &str) -> ChartValueFormat {
    if matches!(series, "cpu" | "memory") {
        ChartValueFormat::Percent
    } else {
        ChartValueFormat::BytesPerSec
    }
}

#[component]
pub(super) fn LiveTelemetry(
    samples: Memo<Vec<Sample>>,
    window: RwSignal<TelemetryWindow>,
    history: ApiResource,
) -> impl IntoView {
    let context = app();
    let series = RwSignal::new("cpu".to_string());
    let points = move |key: &str| {
        let points: Vec<Point> = samples.with(|samples| {
            samples
                .iter()
                .filter_map(|s| s.metric(key).map(|y| Point { x: s.at, y }))
                .collect()
        });
        lttb(&points, 600)
    };
    let chart_primary = Memo::new(move |_| match series.get().as_str() {
        "network" => points("rx"),
        "disk" => points("read"),
        other => points(other),
    });
    let chart_secondary = Memo::new(move |_| match series.get().as_str() {
        "network" => points("tx"),
        "disk" => points("write"),
        _ => vec![],
    });
    let chart_format = Signal::derive(move || series_value_format(&series.get()));
    let chart_time_format = Signal::derive(move || window.get().time_format());
    let chart_gap = Signal::derive(|| Some(GAP_THRESHOLD_MS));
    let chart_primary_label = Signal::derive(move || series_labels(&series.get()).0.to_string());
    let chart_secondary_label = Signal::derive(move || series_labels(&series.get()).1.to_string());
    let chart_coverage =
        Memo::new(move |_| chart_primary.with(|p| summarize_coverage(p, window.get())));
    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-live">
            <div class="af-v2-panel-head">
                <h3>{move || tt(context, "Overview.liveTelemetry")}</h3>
                <div class="af-v2-tools">
                    <div
                        role="group"
                        aria-label=move || tt(context, "Telemetry History Window")
                        class="af-v2-seg"
                    >
                        {TelemetryWindow::ALL
                            .into_iter()
                            .map(|option| {
                                let key = option.key();
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || (window.get() == option).to_string()
                                        data-testid=format!("history-window-{key}")
                                        on:click=move |_| window.set(option)
                                    >
                                        {move || tt(context, key)}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>
            </div>
            <div
                role="group"
                aria-label=move || tt(context, "Telemetry metric series")
                class="af-v2-seg af-ov-series-seg"
            >
                {SERIES_OPTIONS
                    .into_iter()
                    .map(|(key, label)| {
                        view! {
                            <button
                                type="button"
                                aria-pressed=move || (series.get() == key).to_string()
                                data-testid=format!("telemetry-series-{key}")
                                on:click=move |_| series.set(key.into())
                            >
                                {move || tt(context, label)}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="af-ov-chart-top">
                <div class="af-v2-legend af-ov-chart-legend">
                    <span class="af-ov-chart-unit">
                        {move || {
                            if matches!(series.get().as_str(), "cpu" | "memory") {
                                tt(context, "Overview.percentUtilization")
                            } else {
                                tt(context, "Overview.bytesPerSecond")
                            }
                        }}
                    </span>
                    <Show when=move || !chart_secondary_label.get().is_empty()>
                        <span class="af-ov-legend-item">
                            <span class="af-v2-swatch" aria-hidden="true"></span>
                            {move || tt(context, &chart_primary_label.get())}
                        </span>
                        <span class="af-ov-legend-item">
                            <span class="af-v2-swatch af-v2-swatch--two" aria-hidden="true"></span>
                            {move || tt(context, &chart_secondary_label.get())}
                        </span>
                    </Show>
                </div>
                <p class="af-ov-chart-cov" data-testid="telemetry-coverage-summary">
                    {move || {
                        let cov = chart_coverage.get();
                        let locale = crate::tabs::l10n::locale(context);
                        let win_label = tt(context, window.get().key());
                        if cov.sample_count == 0 {
                            tt_with(
                                context,
                                "0 samples ({window} window)",
                                &[("window", &win_label)],
                            )
                        } else if cov.is_sparse() {
                            collecting_samples_label(context, cov.sample_count, &win_label)
                        } else {
                            let span_str = format_duration_span(
                                (cov.observed_span_ms / 1000.0).round() as u64,
                                &locale,
                            );
                            let base = tt_with(
                                context,
                                "{count} samples · {span} observed of {window}",
                                &[
                                    ("count", &cov.sample_count.to_string()),
                                    ("span", &span_str),
                                    ("window", &win_label),
                                ],
                            );
                            if cov.gap_count > 0 {
                                format!(
                                    "{base} · {}",
                                    tt_with(
                                        context,
                                        "{count} gaps",
                                        &[("count", &cov.gap_count.to_string())],
                                    )
                                )
                            } else {
                                base
                            }
                        }
                    }}
                </p>
            </div>
            <div class="af-ov-chart">
                <AreaChart
                    points=chart_primary
                    secondary=chart_secondary
                    label="Historical and live system telemetry"
                    primary_label=chart_primary_label
                    secondary_label=chart_secondary_label
                    stroke="var(--af-v2-accent)"
                    fill="var(--af-v2-area-1)"
                    secondary_stroke="var(--af-v2-series-2)"
                    secondary_fill="var(--af-v2-area-2)"
                    value_format=chart_format
                    time_format=chart_time_format
                    gap_threshold_x=chart_gap
                    height=240.0
                    compact_insets=true
                />
            </div>
            <Show when=move || history.loading.get()>
                <p role="status" class="af-ov-chart-status">
                    {move || tt(context, "Loading selected history window…")}
                </p>
            </Show>
            <Show when=move || history.error.get().is_some()>
                <div role="status" class="af-v2-callout af-ov-chart-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>
                            {move || {
                                tt(
                                    context,
                                    "History unavailable. Showing measured live telemetry.",
                                )
                            }}
                        </span>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm shrink-0"
                        on:click=move |_| history.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </div>
            </Show>
            <Show when=move || {
                !history.loading.get()
                    && chart_primary.with(Vec::is_empty)
                    && chart_secondary.with(Vec::is_empty)
            }>
                <p class="af-ov-chart-status">
                    {move || tt(context, "No samples for this series in the selected window.")}
                </p>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_helpers_map_all_eight_series_and_value_formats() {
        assert_eq!(SERIES_OPTIONS.len(), 8);
        assert_eq!(series_labels("cpu"), ("CPU %", ""));
        assert_eq!(series_labels("memory"), ("Memory %", ""));
        assert_eq!(series_labels("network"), ("Network RX", "Network TX"));
        assert_eq!(series_labels("disk"), ("Disk Read", "Disk Write"));
        assert_eq!(series_labels("rx"), ("Network RX", ""));
        assert_eq!(series_labels("tx"), ("Network TX", ""));
        assert_eq!(series_labels("read"), ("Disk Read", ""));
        assert_eq!(series_labels("write"), ("Disk Write", ""));
        assert_eq!(series_labels("unknown"), ("CPU %", ""));

        assert_eq!(series_value_format("cpu"), ChartValueFormat::Percent);
        assert_eq!(series_value_format("memory"), ChartValueFormat::Percent);
        assert_eq!(
            series_value_format("network"),
            ChartValueFormat::BytesPerSec
        );
        assert_eq!(series_value_format("disk"), ChartValueFormat::BytesPerSec);
        assert_eq!(series_value_format("rx"), ChartValueFormat::BytesPerSec);
        assert_eq!(series_value_format("write"), ChartValueFormat::BytesPerSec);
    }
}
