//! Live telemetry summary cards: CPU, memory, network and disk I/O.
use super::gauge::Gauge;
use crate::state::app;
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_core::charts::{ChartValueFormat, Point};
use af_web_ui::{Icon, IconName, TimeSparkline};
use leptos::prelude::*;
use serde_json::Value;

const BYTES_PER_GIB: f64 = 1_073_741_824.0;

fn live_disk_rates(metrics: &Value, samples: &[Sample]) -> (Option<f64>, Option<f64>) {
    let live_read = number(
        metrics,
        &[
            "/disk_io/read_bytes_sec",
            "/disk_read_bps",
            "/disk_io/read_bps",
            "/disk_io/read",
        ],
    )
    .filter(|n| n.is_finite() && *n >= 0.0)
    .or_else(|| parse_rate(&metrics["disk_io"]["read_speed"]));
    let live_write = number(
        metrics,
        &[
            "/disk_io/write_bytes_sec",
            "/disk_write_bps",
            "/disk_io/write_bps",
            "/disk_io/write",
        ],
    )
    .filter(|n| n.is_finite() && *n >= 0.0)
    .or_else(|| parse_rate(&metrics["disk_io"]["write_speed"]));
    let fallback = samples.last();
    (
        live_read.or_else(|| fallback.and_then(|s| s.read)),
        live_write.or_else(|| fallback.and_then(|s| s.write)),
    )
}

fn live_network_rates(metrics: &Value, samples: &[Sample]) -> (Option<f64>, Option<f64>) {
    let live_rx = number(
        metrics,
        &[
            "/net_rx_bps",
            "/net_down_bps",
            "/network/rx_bps",
            "/network/rx_bytes_sec",
        ],
    )
    .filter(|n| n.is_finite() && *n >= 0.0)
    .or_else(|| parse_rate(&metrics["network"]["down"]));
    let live_tx = number(
        metrics,
        &[
            "/net_tx_bps",
            "/net_up_bps",
            "/network/tx_bps",
            "/network/tx_bytes_sec",
        ],
    )
    .filter(|n| n.is_finite() && *n >= 0.0)
    .or_else(|| parse_rate(&metrics["network"]["up"]));
    let fallback = samples.last();
    (
        live_rx.or_else(|| fallback.and_then(|s| s.rx)),
        live_tx.or_else(|| fallback.and_then(|s| s.tx)),
    )
}

fn total_disk_rate(read: Option<f64>, write: Option<f64>) -> Option<f64> {
    match (read, write) {
        (Some(r), Some(w)) => Some(r + w),
        (Some(r), None) => Some(r),
        (None, Some(w)) => Some(w),
        (None, None) => None,
    }
}

fn split_value_parts(formatted: &str) -> (&str, &'static str, Option<&str>) {
    match split_value_unit(formatted) {
        (num, Some("%")) => (num, "", Some("%")),
        (num, Some(unit)) => (num, " ", Some(unit)),
        (num, None) => (num, "", None),
    }
}

fn render_split_value(formatted: &str) -> impl IntoView {
    let (num, sep, unit) = split_value_parts(formatted);
    let num = num.to_string();
    let unit = unit.map(str::to_string);
    view! {
        {num}
        {unit.map(|u| view! { {sep}<small>{u}</small> })}
    }
}

fn has_per_core_metrics(metrics: &Value) -> bool {
    !list(metrics, &["/per_core_cpu", "/cpu/cores", "/cpu_cores"]).is_empty()
}

fn swap_footer_segments(template: &str, used: &str, total: &str, pct: &str) -> Vec<(bool, String)> {
    const USED: &str = "{used}";
    const TOTAL: &str = "{total}";
    const PCT: &str = "{pct}";
    if let Some(u_start) = template.find(USED) {
        let after_used = &template[u_start + USED.len()..];
        if let Some(t_rel) = after_used.find(TOTAL) {
            let t_end = u_start + USED.len() + t_rel + TOTAL.len();
            let after_total = &template[t_end..];
            let sep_rel = after_total
                .find('·')
                .or_else(|| after_total.find(PCT))
                .unwrap_or(after_total.len());
            let raw_span = &template[u_start..t_end + sep_rel];
            let trimmed_span = raw_span.trim_end();
            let trailing_ws_len = raw_span.len() - trimmed_span.len();
            let prefix = &template[..u_start];
            let suffix = &template[t_end + sep_rel - trailing_ws_len..];
            let mut segments = Vec::with_capacity(3);
            if !prefix.is_empty() {
                segments.push((false, prefix.replace(PCT, pct)));
            }
            segments.push((true, trimmed_span.replace(USED, used).replace(TOTAL, total)));
            if !suffix.is_empty() {
                segments.push((false, suffix.replace(PCT, pct)));
            }
            return segments;
        }
    }
    vec![(
        false,
        template
            .replace(USED, used)
            .replace(TOTAL, total)
            .replace(PCT, pct),
    )]
}

fn since_boot_footer_segments(template: &str, rx: &str, tx: &str) -> Vec<(bool, String)> {
    const RX: &str = "{rx}";
    const TX: &str = "{tx}";
    let mut segments = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let next = [
            rest.find(RX).map(|i| (i, RX, rx)),
            rest.find(TX).map(|i| (i, TX, tx)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|(i, _, _)| *i);
        match next {
            Some((idx, token, value)) => {
                if idx > 0 {
                    segments.push((false, rest[..idx].to_string()));
                }
                segments.push((true, value.to_string()));
                rest = &rest[idx + token.len()..];
            }
            None => {
                segments.push((false, rest.to_string()));
                break;
            }
        }
    }
    segments
}

fn render_emphasized_segments(segments: Vec<(bool, String)>) -> impl IntoView {
    segments
        .into_iter()
        .map(|(strong, text)| {
            if strong {
                view! { <b>{text}</b> }.into_any()
            } else {
                view! { {text} }.into_any()
            }
        })
        .collect_view()
}

/// A piece of the Network "since boot" footer: plain text, or a label + value pair
/// ("RX " + "14.8 TiB") that is rendered unbreakable so a value never wraps away from its label.
#[derive(Debug, PartialEq)]
enum FooterPiece {
    Text(String),
    Pair { label: String, value: String },
}

/// Groups each emphasized value with the last word of the text before it (its label).
/// The concatenated text is unchanged, so the footer reads exactly as before.
fn pair_footer_segments(segments: Vec<(bool, String)>) -> Vec<FooterPiece> {
    let mut pieces: Vec<FooterPiece> = Vec::new();
    for (strong, text) in segments {
        if !strong {
            pieces.push(FooterPiece::Text(text));
            continue;
        }
        let label = match pieces.pop() {
            Some(FooterPiece::Text(prev)) => {
                let mut split = prev
                    .trim_end()
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map(|(i, c)| i + c.len_utf8())
                    .unwrap_or(0);
                // Keep a preceding "/" separator (" / TX ") attached to the right pair so a wrap
                // moves "/ TX ..." cleanly onto the next line instead of leaving a dangling "/".
                let before_trimmed = prev[..split].trim_end();
                if let Some(prefix) = before_trimmed.strip_suffix('/') {
                    if prefix.is_empty() || prefix.chars().last().is_some_and(char::is_whitespace) {
                        split = prefix.len();
                    }
                }
                if split > 0 {
                    pieces.push(FooterPiece::Text(prev[..split].to_string()));
                }
                prev[split..].to_string()
            }
            Some(other) => {
                pieces.push(other);
                String::new()
            }
            None => String::new(),
        };
        pieces.push(FooterPiece::Pair { label, value: text });
    }
    pieces
}

fn render_footer_pairs(segments: Vec<(bool, String)>) -> impl IntoView {
    pair_footer_segments(segments)
        .into_iter()
        .map(|piece| match piece {
            FooterPiece::Text(text) => view! { {text} }.into_any(),
            FooterPiece::Pair { label, value } => view! {
                <span class="af-ov-kpi-foot-pair">{label}<b>{value}</b></span>
            }
            .into_any(),
        })
        .collect_view()
}

#[component]
pub(in crate::tabs::overview) fn TelemetrySummary(
    cpu: Signal<Option<f64>>,
    memory: Signal<Option<f64>>,
    cpu_points: Signal<Vec<Point>>,
    memory_points: Signal<Vec<Point>>,
    rx_points: Signal<Vec<Point>>,
    tx_points: Signal<Vec<Point>>,
    read_points: Signal<Vec<Point>>,
    write_points: Signal<Vec<Point>>,
    samples: Memo<Vec<Sample>>,
    window: RwSignal<TelemetryWindow>,
    hardware_view: Memo<Value>,
) -> impl IntoView {
    let context = app();
    let cores_open = RwSignal::new(false);
    let ifaces_open = RwSignal::new(false);
    let has_cores = Memo::new(move |_| context.metrics.with(has_per_core_metrics));
    let net_rates = Memo::new(move |_| {
        context
            .metrics
            .with(|m| samples.with(|s| live_network_rates(m, s)))
    });
    let disk_rates = Memo::new(move |_| {
        context
            .metrics
            .with(|m| samples.with(|s| live_disk_rates(m, s)))
    });
    let disk_share = Memo::new(move |_| {
        let (r, w) = disk_rates.get();
        disk_io_share(r, w)
    });
    let time_fmt = Signal::derive(move || window.get().time_format());
    let gap = Signal::derive(|| Some(GAP_THRESHOLD_MS));
    let sparse_hint = move |pts: Signal<Vec<Point>>| {
        move || {
            let cov = pts.with(|p| summarize_coverage(p, window.get()));
            cov.is_sparse().then(|| {
                let win_label = tt(context, window.get().key());
                collecting_samples_label(context, cov.sample_count, &win_label)
            })
        }
    };
    view! {
        <section
            class=move || {
                if context.immersive_overview.get() {
                    "af-ov-kpis af-ov-kpis--immersive"
                } else {
                    "af-ov-kpis"
                }
            }
            aria-label=move || tt(context, "Telemetry summary")
        >
            <article class="af-v2-panel af-ov-kpi">
                <div class="af-ov-kpi-top">
                    <h3 class="af-ov-kpi-label">
                        <Icon name=IconName::Cpu class="af-ov-kpi-icon" />
                        {move || tt(context, "Overview.cpuUtilization")}
                    </h3>
                    {move || {
                        hardware_view
                            .with(|hw| context.metrics.with(|m| cpu_thread_count(hw, m)))
                            .map(|count| {
                                view! {
                                    <span class="af-ov-kpi-aside">
                                        {tt_with(
                                            context,
                                            "{threads} threads",
                                            &[("threads", &count.to_string())],
                                        )}
                                    </span>
                                }
                            })
                    }}
                    <p class="af-ov-kpi-val">
                        {move || render_split_value(&percent(cpu.get()))}
                    </p>
                    <p class="af-ov-kpi-sub">
                        {move || {
                            context.metrics.with(|v| {
                                let loads = list(v, &["/load_average"])
                                    .iter()
                                    .take(3)
                                    .map(|value| {
                                        value
                                            .as_f64()
                                            .map(|n| format!("{n:.2}"))
                                            .unwrap_or_else(|| "—".into())
                                    })
                                    .collect::<Vec<_>>();
                                let freq = cpu_frequency_mhz(v);
                                tt_with(
                                    context,
                                    if freq.is_some() {
                                        "Overview.loadSummary"
                                    } else {
                                        "Overview.loadOnly"
                                    },
                                    &[
                                        ("freq", freq.as_deref().unwrap_or("—")),
                                        ("l1", loads.first().map(String::as_str).unwrap_or("—")),
                                        ("l5", loads.get(1).map(String::as_str).unwrap_or("—")),
                                        ("l15", loads.get(2).map(String::as_str).unwrap_or("—")),
                                    ],
                                )
                            })
                        }}
                    </p>
                </div>
                <div class="af-ov-spark">
                    <TimeSparkline
                        points=cpu_points
                        label="CPU utilization history"
                        primary_label="CPU %"
                        stroke="var(--af-v2-accent)"
                        fill="var(--af-v2-area-1)"
                        value_format=ChartValueFormat::Percent
                        time_format=time_fmt
                        gap_threshold_x=gap
                        height=56.0
                        mini=true
                    />
                    {move || sparse_hint(cpu_points)().map(|msg| view! {
                        <p class="af-ov-sparse">{msg}</p>
                    })}
                </div>
                <div class="af-ov-kpi-foot">
                    <span>{move || tt(context, window.get().last_label_key())}</span>
                    <Show when=move || has_cores.get()>
                        <button
                            type="button"
                            class="af-ov-mini-disc"
                            aria-expanded=move || cores_open.get().to_string()
                            aria-controls="af-ov-cpu-cores"
                            on:click=move |_| cores_open.update(|open| *open = !*open)
                        >
                            {move || tt(context, "Per-core utilization")}
                            <Icon name=IconName::ChevronDown class="af-ov-mini-disc-chev" />
                        </button>
                    </Show>
                </div>
                <div
                    id="af-ov-cpu-cores"
                    class="af-ov-cores"
                    hidden=move || !cores_open.get() || !has_cores.get()
                >
                    <Show when=move || cores_open.get() && has_cores.get()>
                        {move || {
                            context.metrics.with(|v| {
                                list(v, &["/per_core_cpu", "/cpu/cores", "/cpu_cores"])
                                    .into_iter()
                                    .enumerate()
                                    .map(|(index, core)| {
                                        let value = core
                                            .as_f64()
                                            .or_else(|| number(&core, &["/usage", "/usage_pct"]));
                                        view! {
                                            <div class="af-ov-core">
                                                <div class="af-ov-core-label">
                                                    <span>
                                                        {move || {
                                                            tt_with(
                                                                context,
                                                                "Core {index}",
                                                                &[("index", &index.to_string())],
                                                            )
                                                        }}
                                                    </span>
                                                    <b>{core_percent(value)}</b>
                                                </div>
                                                <Gauge
                                                    label=Signal::derive(move || {
                                                        tt_with(
                                                            context,
                                                            "Overview.coreGaugeLabel",
                                                            &[("index", &index.to_string())],
                                                        )
                                                    })
                                                    value=Signal::derive(move || value)
                                                />
                                            </div>
                                        }
                                    })
                                    .collect_view()
                            })
                        }}
                    </Show>
                </div>
            </article>
            <article class="af-v2-panel af-ov-kpi">
                <div class="af-ov-kpi-top">
                    <h3 class="af-ov-kpi-label">
                        <Icon name=IconName::MemoryStick class="af-ov-kpi-icon" />
                        {move || tt(context, "Overview.memorySwap")}
                    </h3>
                    {move || {
                        let locale = crate::tabs::l10n::locale(context);
                        context
                            .metrics
                            .with(|v| gib(v, "memory", "total"))
                            .filter(|total| total.is_finite() && *total > 0.0)
                            .map(|total| {
                                view! {
                                    <span class="af-ov-kpi-aside">
                                        {bytes(&locale, Some(total * BYTES_PER_GIB))}
                                    </span>
                                }
                            })
                    }}
                    <p class="af-ov-kpi-val">
                        {move || render_split_value(&percent(memory.get()))}
                    </p>
                    <p class="af-ov-kpi-sub">
                        {move || {
                            context.metrics.with(|v| {
                                match (gib(v, "memory", "used"), gib(v, "memory", "total")) {
                                    (Some(used), Some(total)) => tt_with(
                                        context,
                                        "Overview.memoryCounter",
                                        &[
                                            ("used", &format!("{used:.1}")),
                                            ("total", &format!("{total:.1}")),
                                            (
                                                "available",
                                                &format!(
                                                    "{:.1}",
                                                    gib(v, "memory", "available")
                                                        .unwrap_or((total - used).max(0.0))
                                                ),
                                            ),
                                        ],
                                    ),
                                    _ => tt(context, "Overview.memoryWaiting"),
                                }
                            })
                        }}
                    </p>
                    <div class="af-ov-kpi-meter">
                        <Gauge label="Physical memory pressure" value=memory />
                    </div>
                </div>
                <div class="af-ov-spark">
                    <TimeSparkline
                        points=memory_points
                        label="Memory usage history"
                        primary_label="Memory %"
                        stroke="var(--af-v2-accent)"
                        fill="var(--af-v2-area-1)"
                        value_format=ChartValueFormat::Percent
                        time_format=time_fmt
                        gap_threshold_x=gap
                        height=56.0
                        mini=true
                    />
                    {move || sparse_hint(memory_points)().map(|msg| view! {
                        <p class="af-ov-sparse">{msg}</p>
                    })}
                </div>
                <div class="af-ov-kpi-foot">
                    <span class="af-ov-kpi-foot-num">
                        {move || {
                            context.metrics.with(|v| {
                                match (gib(v, "swap", "used"), gib(v, "swap", "total")) {
                                    (Some(used), Some(total)) if total > 0.0 => {
                                        let template = tt(context, "Overview.swapCounter");
                                        let segments = swap_footer_segments(
                                            &template,
                                            &format!("{used:.2}"),
                                            &format!("{total:.1}"),
                                            &format!("{:.1}%", used / total * 100.0),
                                        );
                                        render_emphasized_segments(segments).into_any()
                                    }
                                    (_, Some(0.0)) => tt(context, "Overview.noSwap").into_any(),
                                    _ => tt(context, "Overview.swapUnavailable").into_any(),
                                }
                            })
                        }}
                    </span>
                </div>
            </article>
            <article class="af-v2-panel af-ov-kpi">
                <div class="af-ov-kpi-top">
                    <h3 class="af-ov-kpi-label">
                        <Icon name=IconName::ArrowDownUp class="af-ov-kpi-icon" />
                        {move || tt(context, "Overview.networkBandwidth")}
                    </h3>
                    <div class="af-ov-kpi-pair">
                        <div class="af-ov-kpi-pair-col">
                            <p class="af-ov-kpi-pair-lab">
                                <span class="af-v2-swatch" aria-hidden="true"></span>
                                {move || tt(context, "Receive")}
                            </p>
                            <p class="af-ov-kpi-val af-ov-kpi-val--pair">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let (rx, _) = net_rates.get();
                                    render_split_value(&rate(&locale, rx))
                                }}
                            </p>
                        </div>
                        <div class="af-ov-kpi-pair-col">
                            <p class="af-ov-kpi-pair-lab">
                                <span class="af-v2-swatch af-v2-swatch--two" aria-hidden="true"></span>
                                {move || tt(context, "Transmit")}
                            </p>
                            <p class="af-ov-kpi-val af-ov-kpi-val--pair">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let (_, tx) = net_rates.get();
                                    render_split_value(&rate(&locale, tx))
                                }}
                            </p>
                        </div>
                    </div>
                </div>
                <div class="af-ov-spark">
                    <TimeSparkline
                        points=rx_points
                        secondary=tx_points
                        label="Network RX and TX throughput history"
                        primary_label="Receive"
                        secondary_label="Transmit"
                        stroke="var(--af-v2-accent)"
                        fill="var(--af-v2-area-1)"
                        secondary_stroke="var(--af-v2-series-2)"
                        secondary_fill="var(--af-v2-area-2)"
                        value_format=ChartValueFormat::BytesPerSec
                        time_format=time_fmt
                        gap_threshold_x=gap
                        height=56.0
                        mini=true
                    />
                    {move || sparse_hint(rx_points)().map(|msg| view! {
                        <p class="af-ov-sparse">{msg}</p>
                    })}
                </div>
                <div class="af-ov-kpi-foot">
                    <span class="af-ov-kpi-foot-num">
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            samples.with(|s| {
                                s.last()
                                    .map(|s| {
                                        let template = tt(context, "Overview.sinceBootIo");
                                        let segments = since_boot_footer_segments(
                                            &template,
                                            &bytes(&locale, s.rx_total),
                                            &bytes(&locale, s.tx_total),
                                        );
                                        render_footer_pairs(segments).into_any()
                                    })
                                    .unwrap_or_else(|| {
                                        tt(context, "Overview.cumulativeUnavailable").into_any()
                                    })
                            })
                        }}
                    </span>
                    <button
                        type="button"
                        class="af-ov-mini-disc"
                        aria-expanded=move || ifaces_open.get().to_string()
                        aria-controls="af-ov-net-ifaces"
                        on:click=move |_| ifaces_open.update(|open| *open = !*open)
                    >
                        {move || tt(context, "Interface breakdown")}
                        <Icon name=IconName::ChevronDown class="af-ov-mini-disc-chev" />
                    </button>
                </div>
                <div
                    id="af-ov-net-ifaces"
                    class="af-ov-ifaces"
                    hidden=move || !ifaces_open.get()
                >
                    <Show when=move || ifaces_open.get()>
                        {move || {
                            context.metrics.with(|v| {
                                let ifaces = list(
                                    v,
                                    &["/network/interfaces", "/network_interfaces", "/interfaces"],
                                );
                                if ifaces.is_empty() {
                                    return view! {
                                        <p class="af-ov-iface-empty">
                                            {move || tt(context, "No interface telemetry reported")}
                                        </p>
                                    }
                                    .into_any();
                                }
                                ifaces
                                    .into_iter()
                                    .map(|nic| {
                                        view! {
                                            <p class="af-ov-iface-row">
                                                {move || {
                                                    let locale = crate::tabs::l10n::locale(context);
                                                    tt_with(
                                                        context,
                                                        "{name} · RX {rx} · TX {tx}",
                                                        &[
                                                            (
                                                                "name",
                                                                &text(
                                                                    &locale,
                                                                    &nic,
                                                                    &["/name", "/interface"],
                                                                ),
                                                            ),
                                                            (
                                                                "rx",
                                                                &rate(
                                                                    &locale,
                                                                    number(&nic, &["/rx_bps"])
                                                                        .or_else(|| {
                                                                            parse_rate(&nic["down"])
                                                                        }),
                                                                ),
                                                            ),
                                                            (
                                                                "tx",
                                                                &rate(
                                                                    &locale,
                                                                    number(&nic, &["/tx_bps"])
                                                                        .or_else(|| {
                                                                            parse_rate(&nic["up"])
                                                                        }),
                                                                ),
                                                            ),
                                                        ],
                                                    )
                                                }}
                                            </p>
                                        }
                                    })
                                    .collect_view()
                                    .into_any()
                            })
                        }}
                    </Show>
                </div>
            </article>
            <article class="af-v2-panel af-ov-kpi" data-testid="disk-io-card">
                <div class="af-ov-kpi-top">
                    <h3 class="af-ov-kpi-label">
                        <Icon name=IconName::HardDrive class="af-ov-kpi-icon" />
                        {move || tt(context, "Disk I/O")}
                    </h3>
                    <span class="af-ov-kpi-aside">
                        {move || {
                            let locale = crate::tabs::l10n::locale(context);
                            let (r, w) = disk_rates.get();
                            tt_with(
                                context,
                                "Total {rate}",
                                &[("rate", &rate(&locale, total_disk_rate(r, w)))],
                            )
                        }}
                    </span>
                    <div class="af-ov-kpi-pair">
                        <div class="af-ov-kpi-pair-col">
                            <p class="af-ov-kpi-pair-lab">
                                <span class="af-v2-swatch" aria-hidden="true"></span>
                                {move || tt(context, "Disk Read")}
                            </p>
                            <p class="af-ov-kpi-val af-ov-kpi-val--pair">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let (r, _) = disk_rates.get();
                                    render_split_value(&rate(&locale, r))
                                }}
                            </p>
                        </div>
                        <div class="af-ov-kpi-pair-col">
                            <p class="af-ov-kpi-pair-lab">
                                <span class="af-v2-swatch af-v2-swatch--two" aria-hidden="true"></span>
                                {move || tt(context, "Disk Write")}
                            </p>
                            <p class="af-ov-kpi-val af-ov-kpi-val--pair">
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let (_, w) = disk_rates.get();
                                    render_split_value(&rate(&locale, w))
                                }}
                            </p>
                        </div>
                    </div>
                </div>
                <div class="af-ov-spark">
                    <TimeSparkline
                        points=read_points
                        secondary=write_points
                        label="Disk read and write throughput history"
                        primary_label="Disk Read"
                        secondary_label="Disk Write"
                        stroke="var(--af-v2-accent)"
                        fill="var(--af-v2-area-1)"
                        secondary_stroke="var(--af-v2-series-2)"
                        secondary_fill="var(--af-v2-area-2)"
                        value_format=ChartValueFormat::BytesPerSec
                        time_format=time_fmt
                        gap_threshold_x=gap
                        height=56.0
                        mini=true
                    />
                    {move || sparse_hint(read_points)().map(|msg| view! {
                        <p class="af-ov-sparse">{msg}</p>
                    })}
                </div>
                <div
                    role="group"
                    aria-label=move || tt(context, "Current disk throughput share")
                    class="af-ov-kpi-foot af-ov-kpi-foot--stack"
                >
                    <div class="af-v2-stack af-v2-stack--thin af-ov-share-bar" aria-hidden="true">
                        {move || {
                            let (read_pct, write_pct) = disk_share.get();
                            view! {
                                {read_pct.filter(|p| *p > 0.0).map(|pct| view! {
                                    <span
                                        class="af-v2-stack-seg"
                                        data-tone="accent"
                                        style:width=format!("{pct:.1}%")
                                    />
                                })}
                                {write_pct.filter(|p| *p > 0.0).map(|pct| view! {
                                    <span
                                        class="af-v2-stack-seg"
                                        data-tone="two"
                                        style:width=format!("{pct:.1}%")
                                    />
                                })}
                            }
                        }}
                    </div>
                    <div class="af-ov-share-labels">
                        <span>
                            {move || tt(context, "Read share")}
                            " "
                            <b>
                                {move || {
                                    let (r, w) = disk_rates.get();
                                    match disk_share.get().0 {
                                        Some(pct) => format!("{pct:.0}%"),
                                        None if r.is_some() || w.is_some() => tt(context, "Idle"),
                                        None => tt(context, "Unavailable"),
                                    }
                                }}
                            </b>
                        </span>
                        <span>
                            {move || tt(context, "Write share")}
                            " "
                            <b>
                                {move || {
                                    let (r, w) = disk_rates.get();
                                    match disk_share.get().1 {
                                        Some(pct) => format!("{pct:.0}%"),
                                        None if r.is_some() || w.is_some() => tt(context, "Idle"),
                                        None => tt(context, "Unavailable"),
                                    }
                                }}
                            </b>
                        </span>
                    </div>
                </div>
            </article>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_disk_rate_sums_available_directions() {
        assert_eq!(total_disk_rate(Some(100.0), Some(50.0)), Some(150.0));
        assert_eq!(total_disk_rate(Some(100.0), None), Some(100.0));
        assert_eq!(total_disk_rate(None, Some(50.0)), Some(50.0));
        assert_eq!(total_disk_rate(None, None), None);
    }

    #[test]
    fn split_value_parts_preserves_space_for_multi_char_units_only() {
        let render_text = |raw: &str| {
            let (num, sep, unit) = split_value_parts(raw);
            format!("{num}{sep}{}", unit.unwrap_or(""))
        };
        assert_eq!(split_value_parts("90.0%"), ("90.0", "", Some("%")));
        assert_eq!(render_text("90.0%"), "90.0%");
        assert_eq!(
            split_value_parts("84.6 MiB/s"),
            ("84.6", " ", Some("MiB/s"))
        );
        assert_eq!(render_text("84.6 MiB/s"), "84.6 MiB/s");
        assert_eq!(
            split_value_parts("1 024,5 Mio/s"),
            ("1 024,5", " ", Some("Mio/s"))
        );
        assert_eq!(render_text("1 024,5 Mio/s"), "1 024,5 Mio/s");
        assert_eq!(split_value_parts("—"), ("—", "", None));
        assert_eq!(render_text("—"), "—");
    }

    #[test]
    fn has_per_core_metrics_detects_populated_core_arrays_only() {
        use serde_json::json;
        assert!(!has_per_core_metrics(&Value::Null));
        assert!(!has_per_core_metrics(&json!({})));
        assert!(!has_per_core_metrics(&json!({ "per_core_cpu": [] })));
        assert!(!has_per_core_metrics(&json!({ "cpu": { "cores": [] } })));
        assert!(has_per_core_metrics(
            &json!({ "per_core_cpu": [12.5, 24.0] })
        ));
        assert!(has_per_core_metrics(&json!({ "cpu_cores": [10.0] })));
        assert!(has_per_core_metrics(
            &json!({ "cpu": { "cores": [{ "usage": 31.2 }] } })
        ));
    }

    #[test]
    fn swap_footer_segments_emphasizes_capacity_span_across_locales() {
        for (template, expected_bold, expected_text) in [
            (
                "Swap {used} / {total} GiB · {pct}",
                "0.42 / 16.0 GiB",
                "Swap 0.42 / 16.0 GiB · 2.6%",
            ),
            (
                "Auslagerung {used} / {total} GiB · {pct}",
                "0.42 / 16.0 GiB",
                "Auslagerung 0.42 / 16.0 GiB · 2.6%",
            ),
            (
                "Espace d’échange {used} / {total} Gio · {pct}",
                "0.42 / 16.0 Gio",
                "Espace d’échange 0.42 / 16.0 Gio · 2.6%",
            ),
            (
                "交换空间 {used} / {total} GiB · {pct}",
                "0.42 / 16.0 GiB",
                "交换空间 0.42 / 16.0 GiB · 2.6%",
            ),
        ] {
            let segs = swap_footer_segments(template, "0.42", "16.0", "2.6%");
            let joined: String = segs.iter().map(|(_, s)| s.as_str()).collect();
            assert_eq!(joined, expected_text);
            let strong: Vec<&str> = segs
                .iter()
                .filter(|(b, _)| *b)
                .map(|(_, s)| s.as_str())
                .collect();
            assert_eq!(strong, vec![expected_bold]);
        }
    }

    #[test]
    fn since_boot_footer_segments_emphasizes_rx_and_tx_across_locales() {
        for (template, expected_text) in [
            (
                "Since boot · RX {rx} / TX {tx}",
                "Since boot · RX 14.8 TiB / TX 9.2 TiB",
            ),
            (
                "Depuis le démarrage · RX {rx} / TX {tx}",
                "Depuis le démarrage · RX 14.8 TiB / TX 9.2 TiB",
            ),
            (
                "自启动以来 · 接收 {rx} / 发送 {tx}",
                "自启动以来 · 接收 14.8 TiB / 发送 9.2 TiB",
            ),
        ] {
            let segs = since_boot_footer_segments(template, "14.8 TiB", "9.2 TiB");
            let joined: String = segs.iter().map(|(_, s)| s.as_str()).collect();
            assert_eq!(joined, expected_text);
            let strong: Vec<&str> = segs
                .iter()
                .filter(|(b, _)| *b)
                .map(|(_, s)| s.as_str())
                .collect();
            assert_eq!(strong, vec!["14.8 TiB", "9.2 TiB"]);
        }
    }

    #[test]
    fn footer_pairs_keep_each_label_with_its_value_and_the_text_unchanged() {
        fn text(pieces: &[FooterPiece]) -> String {
            pieces
                .iter()
                .map(|p| match p {
                    FooterPiece::Text(t) => t.clone(),
                    FooterPiece::Pair { label, value } => format!("{label}{value}"),
                })
                .collect()
        }
        fn pair(label: &str, value: &str) -> FooterPiece {
            FooterPiece::Pair {
                label: label.into(),
                value: value.into(),
            }
        }
        for (template, rx, tx, lead, rx_label, mid, tx_label) in [
            (
                "Since boot · RX {rx} / TX {tx}",
                "Unavailable",
                "Unavailable",
                "Since boot · ",
                "RX ",
                " ",
                "/ TX ",
            ),
            (
                "Seit Systemstart · RX {rx} / TX {tx}",
                "14,8 TiB",
                "9,2 TiB",
                "Seit Systemstart · ",
                "RX ",
                " ",
                "/ TX ",
            ),
            (
                "自启动以来 · 接收 {rx} / 发送 {tx}",
                "14.8 TiB",
                "9.2 TiB",
                "自启动以来 · ",
                "接收 ",
                " ",
                "/ 发送 ",
            ),
        ] {
            let segments = since_boot_footer_segments(template, rx, tx);
            let expected = segments.iter().map(|(_, s)| s.as_str()).collect::<String>();
            let pieces = pair_footer_segments(segments);
            assert_eq!(text(&pieces), expected);
            assert_eq!(
                pieces,
                vec![
                    FooterPiece::Text(lead.into()),
                    pair(rx_label, rx),
                    FooterPiece::Text(mid.into()),
                    pair(tx_label, tx),
                ]
            );
        }
        // A value with no text before it still renders, with an empty label.
        assert_eq!(
            pair_footer_segments(vec![(true, "1 GiB".into()), (false, " total".into())]),
            vec![pair("", "1 GiB"), FooterPiece::Text(" total".into())]
        );
        // A label glued to the start of the template becomes the whole label.
        assert_eq!(
            pair_footer_segments(vec![(false, "RX ".into()), (true, "1 GiB".into())]),
            vec![pair("RX ", "1 GiB")]
        );
    }
}
