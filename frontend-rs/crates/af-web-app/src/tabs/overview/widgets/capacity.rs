//! Administrator capacity predictions and bandwidth recommendations.
use crate::state::{app, json_rows, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_core::{
    api::ApiClient,
    charts::{ChartTimeFormat, ChartValueFormat},
};
use af_web_ui::{Icon, IconName, TimeSparkline};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

fn bandwidth_limits(recommendation: &Value) -> Option<Value> {
    let upload = recommendation["recommended_upload_kbps"]
        .as_i64()
        .filter(|value| *value >= 0)?;
    let download = recommendation["recommended_download_kbps"]
        .as_i64()
        .filter(|value| *value >= 0)?;
    Some(serde_json::json!({ "upload_kbps": upload, "download_kbps": download }))
}

fn trend_chip_tone(trend: &str) -> Option<&'static str> {
    match trend.trim().to_ascii_lowercase().as_str() {
        "increasing" => Some("warn"),
        "critical" => Some("bad"),
        "stable" => Some("ok"),
        // "decreasing" stays neutral (indigo/accent is reserved for selection and primary actions).
        _ => None,
    }
}

fn trend_display_key(trend: &str) -> Option<&'static str> {
    match trend.trim().to_ascii_lowercase().as_str() {
        "increasing" => Some("Increasing"),
        "critical" => Some("Critical"),
        "stable" => Some("Stable"),
        "decreasing" => Some("Decreasing"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BandwidthDiagnostics {
    partial_apply: bool,
    warning: Option<String>,
    warnings: Vec<String>,
    recovery: Option<String>,
    message: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BandwidthApplyOutcome {
    message: String,
    is_error: bool,
    is_partial_or_warning: bool,
}

impl BandwidthApplyOutcome {
    fn aria_role(&self) -> &'static str {
        if self.is_error {
            "alert"
        } else {
            "status"
        }
    }

    fn callout_tone(&self) -> &'static str {
        if self.is_partial_or_warning {
            "warn"
        } else if self.is_error {
            "bad"
        } else {
            "ok"
        }
    }
}

fn non_empty_str(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_bandwidth_diagnostics(payload: &Value) -> BandwidthDiagnostics {
    let partial_apply = payload["partial_apply"].as_bool() == Some(true)
        || payload["partialApply"].as_bool() == Some(true)
        || payload["status"].as_str().is_some_and(|s| {
            s.eq_ignore_ascii_case("partial") || s.eq_ignore_ascii_case("partial_apply")
        });

    let warning = ["/warning", "/recovery_warning", "/recoveryWarning"]
        .iter()
        .find_map(|ptr| payload.pointer(ptr).and_then(non_empty_str));

    let mut warnings = Vec::new();
    if let Some(items) = payload["warnings"].as_array() {
        for item in items {
            if let Some(text) = non_empty_str(item) {
                if warning.as_deref() != Some(text.as_str()) && !warnings.contains(&text) {
                    warnings.push(text);
                }
            }
        }
    }

    let recovery = [
        "/recovery_diagnostic",
        "/recoveryDiagnostic",
        "/recovery_error",
        "/recoveryError",
        "/recovery_message",
        "/recoveryMessage",
        "/recovery",
        "/diagnostic",
        "/rollback_error",
        "/rollbackError",
    ]
    .iter()
    .find_map(|ptr| payload.pointer(ptr).and_then(non_empty_str));

    let message = non_empty_str(&payload["message"]);
    let error = non_empty_str(&payload["error"]);

    BandwidthDiagnostics {
        partial_apply,
        warning,
        warnings,
        recovery,
        message,
        error,
    }
}

fn summarize_bandwidth_apply_outcome(
    context: crate::state::AppContext,
    ok: bool,
    status: u16,
    payload: &Value,
    raw_body: &str,
    requested_limits: &Value,
) -> BandwidthApplyOutcome {
    let diag = extract_bandwidth_diagnostics(payload);
    let has_partial_or_warning = diag.partial_apply
        || diag.warning.is_some()
        || !diag.warnings.is_empty()
        || diag.recovery.is_some();

    if ok && !has_partial_or_warning {
        return BandwidthApplyOutcome {
            message: format_bandwidth_applied_toast(context, payload, requested_limits),
            is_error: false,
            is_partial_or_warning: false,
        };
    }

    let mut parts: Vec<String> = Vec::new();
    let push_unique = |parts: &mut Vec<String>, text: String| {
        let trimmed = text.trim();
        if !trimmed.is_empty() && !parts.iter().any(|existing| existing == trimmed) {
            parts.push(trimmed.to_string());
        }
    };

    if diag.partial_apply {
        let (client, rx, tx) = parse_bandwidth_applied_details(payload, requested_limits);
        let headline = tt(context, "Bandwidth limits partially applied");
        let detail = match (client, rx, tx) {
            (Some(c), Some(r), Some(t)) => {
                let limits_text = tt_with(
                    context,
                    "RX {rx} KiB/s · TX {tx} KiB/s",
                    &[("rx", &r.to_string()), ("tx", &t.to_string())],
                );
                format!("{headline} ({c}: {limits_text})")
            }
            (Some(c), _, _) => format!("{headline} ({c})"),
            _ => headline,
        };
        push_unique(&mut parts, detail);
        if let Some(msg) = diag.message.as_ref().or(diag.error.as_ref()) {
            push_unique(&mut parts, tt(context, msg));
        }
    } else if !ok {
        if let Some(msg) = diag.message.as_ref().or(diag.error.as_ref()) {
            push_unique(&mut parts, tt(context, msg));
        } else if !raw_body.trim().is_empty() && payload.is_null() {
            push_unique(&mut parts, raw_body.trim().to_string());
        } else {
            push_unique(
                &mut parts,
                tt_with(
                    context,
                    "Bandwidth apply failed (HTTP {status})",
                    &[("status", &status.to_string())],
                ),
            );
        }
    } else {
        push_unique(
            &mut parts,
            format_bandwidth_applied_toast(context, payload, requested_limits),
        );
    }

    if let Some(warning) = diag.warning {
        push_unique(&mut parts, tt(context, &warning));
    }
    for extra in diag.warnings {
        push_unique(&mut parts, tt(context, &extra));
    }
    if let Some(recovery) = diag.recovery {
        push_unique(&mut parts, tt(context, &recovery));
    }

    BandwidthApplyOutcome {
        message: parts.join(" — "),
        is_error: true,
        is_partial_or_warning: has_partial_or_warning,
    }
}

fn format_bandwidth_applied_toast(
    context: crate::state::AppContext,
    response: &Value,
    requested_limits: &Value,
) -> String {
    let base = tt(context, "Bandwidth limits applied");
    let (client, rx, tx) = parse_bandwidth_applied_details(response, requested_limits);
    match (client, rx, tx) {
        (Some(c), Some(r), Some(t)) => {
            let limits_text = tt_with(
                context,
                "RX {rx} KiB/s · TX {tx} KiB/s",
                &[("rx", &r.to_string()), ("tx", &t.to_string())],
            );
            format!("{base} ({c}: {limits_text})")
        }
        (Some(c), _, _) => format!("{base} ({c})"),
        (None, Some(r), Some(t)) => {
            let limits_text = tt_with(
                context,
                "RX {rx} KiB/s · TX {tx} KiB/s",
                &[("rx", &r.to_string()), ("tx", &t.to_string())],
            );
            format!("{base} ({limits_text})")
        }
        (None, _, _) => base,
    }
}

fn parse_bandwidth_applied_details(
    response: &Value,
    requested_limits: &Value,
) -> (Option<String>, Option<i64>, Option<i64>) {
    let client = response["applied_client"]
        .as_str()
        .or_else(|| response["client"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let rx = response["download_kbps"]
        .as_i64()
        .or_else(|| requested_limits["download_kbps"].as_i64());
    let tx = response["upload_kbps"]
        .as_i64()
        .or_else(|| requested_limits["upload_kbps"].as_i64());
    (client, rx, tx)
}

#[component]
pub(in crate::tabs::overview) fn CapacityPredictions() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let report = use_api_when(
        can_read_settings,
        "/api/v1/admin/ai/predictions".to_string(),
    );
    let history_30d = use_api_when(can_read_settings, capacity_history_url());
    let capacity_series =
        Memo::new(move |_| derive_capacity_history(&json_rows(&history_30d.data.get())));
    let busy = RwSignal::new(false);
    let applying = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let apply_ticket = RwSignal::new(0u64);
    let bandwidth = RwSignal::new(Value::Null);
    let bandwidth_feedback = RwSignal::new(None::<BandwidthApplyOutcome>);
    let last_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        context.area_revocation_epoch_untracked(PeerArea::Settings),
    ));
    Effect::new(move |_| {
        let next = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            context.area_revocation_epoch(PeerArea::Settings),
        );
        let allowed = can_read_settings.get();
        if last_epochs.get_value() == next && allowed {
            return;
        }
        last_epochs.set_value(next);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        apply_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        applying.set(false);
        bandwidth.set(Value::Null);
        bandwidth_feedback.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Network);
        if !context.can_write_area(PeerArea::Network) {
            apply_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            applying.set(false);
            bandwidth_feedback.set(None);
        }
    });
    view! {
        <section class="af-v2-panel af-v2-panel--pad af-ov-capacity">
            <div class="af-v2-panel-head">
                <div class="af-ov-head-group">
                    <h3>{move || tt(context, "Overview.capacityPredictions")}</h3>
                    <span class="af-v2-meta tabular-nums">
                        {move || {
                            let (samples_n, observed_days) =
                                capacity_series.with(|s| (s.sample_count, s.observed_days));
                            tt_with(
                                context,
                                "30d history · {samples} samples · {days} days observed",
                                &[
                                    ("samples", &samples_n.to_string()),
                                    ("days", &observed_days.to_string()),
                                ],
                            )
                        }}
                    </span>
                </div>
                <div class="af-v2-tools">
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        disabled=move || {
                            busy.get()
                                || applying.get()
                                || !context.can_write_area(PeerArea::Settings)
                        }
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Settings, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if !context.is_admin()
                                || !context.can_write_area(PeerArea::Settings)
                                || busy.get_untracked()
                                || applying.get_untracked()
                            {
                                return;
                            }
                            let epoch = context.session_epoch.get_untracked();
                            let server_epoch = context.server_epoch.get_untracked();
                            let settings_grant =
                                context.area_revocation_epoch_untracked(PeerArea::Settings);
                            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                            let ticket = action_ticket.get_untracked();
                            busy.set(true);
                            let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(
                                busy,
                                action_ticket,
                                ticket,
                            );
                            history_30d.refresh();
                            spawn_local(async move {
                                let result = ApiClient
                                    .post("/api/v1/admin/ai/predictions/analyze", None)
                                    .await;
                                if busy.is_disposed()
                                    || action_ticket.try_get_untracked() != Some(ticket)
                                    || context.session_epoch.try_get_untracked() != Some(epoch)
                                    || context.server_epoch.try_get_untracked()
                                        != Some(server_epoch)
                                    || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                        != settings_grant
                                    || !context.is_admin_untracked()
                                    || !context.can_read_area_untracked(PeerArea::Settings)
                                    || !context.can_write_area_untracked(PeerArea::Settings)
                                {
                                    return;
                                }
                                match result {
                                    Ok(value) => report.commit(value),
                                    Err(e)
                                        if matches!(
                                            e.code.as_deref(),
                                            Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                                        ) =>
                                    {
                                        return;
                                    }
                                    Err(e) => context.toast(tt(context, &e.message), true),
                                }
                                busy_guard.release();
                            });
                        }
                    >
                        <Icon name=IconName::Sparkles />
                        <span>{move || tt(context, "Analyze capacity")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        disabled=move || {
                            busy.get()
                                || applying.get()
                                || !context.can_write_area(PeerArea::Settings)
                        }
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Settings, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if !context.is_admin()
                                || !context.can_write_area(PeerArea::Settings)
                                || busy.get_untracked()
                                || applying.get_untracked()
                            {
                                return;
                            }
                            let epoch = context.session_epoch.get_untracked();
                            let server_epoch = context.server_epoch.get_untracked();
                            let settings_grant =
                                context.area_revocation_epoch_untracked(PeerArea::Settings);
                            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                            let ticket = action_ticket.get_untracked();
                            busy.set(true);
                            let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(
                                busy,
                                action_ticket,
                                ticket,
                            );
                            bandwidth_feedback.set(None);
                            spawn_local(async move {
                                let result = ApiClient
                                    .post("/api/v1/admin/ai/bandwidth/analyze", None)
                                    .await;
                                if busy.is_disposed()
                                    || action_ticket.try_get_untracked() != Some(ticket)
                                    || context.session_epoch.try_get_untracked() != Some(epoch)
                                    || context.server_epoch.try_get_untracked()
                                        != Some(server_epoch)
                                    || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                        != settings_grant
                                    || !context.is_admin_untracked()
                                    || !context.can_read_area_untracked(PeerArea::Settings)
                                    || !context.can_write_area_untracked(PeerArea::Settings)
                                {
                                    return;
                                }
                                match result {
                                    Ok(value) => bandwidth.set(value),
                                    Err(e)
                                        if matches!(
                                            e.code.as_deref(),
                                            Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                                        ) =>
                                    {
                                        return;
                                    }
                                    Err(e) => context.toast(tt(context, &e.message), true),
                                }
                                busy_guard.release();
                            });
                        }
                    >
                        <Icon name=IconName::Gauge />
                        <span>{move || tt(context, "Analyze bandwidth")}</span>
                    </button>
                </div>
            </div>
            <Show when=move || !can_read_settings.get()>
                <div role="status" class="af-v2-callout af-ov-inline-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Settings, false)
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                </div>
            </Show>
            <Show when=move || history_30d.error.get().is_some()>
                <div role="status" class="af-v2-callout af-ov-inline-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>{move || tt(context, "30-day capacity history unavailable.")}</span>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        on:click=move |_| history_30d.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </div>
            </Show>
            <div class="af-ov-trends" data-testid="capacity-history-plots">
                {[
                    ("cpu_trend", "CPU trend", "cpu", ChartValueFormat::Percent),
                    ("memory_trend", "Memory trend", "memory", ChartValueFormat::Percent),
                    ("disk_io_trend", "Disk I/O trend", "disk", ChartValueFormat::BytesPerSec),
                    ("network_trend", "Network trend", "network", ChartValueFormat::BytesPerSec),
                ]
                    .into_iter()
                    .map(|(trend_key, label, series_kind, fmt)| {
                        let pts = Signal::derive(move || {
                            capacity_series.with(|s| match series_kind {
                                "memory" => s.memory.clone(),
                                "disk" => s.disk_io.clone(),
                                "network" => s.network.clone(),
                                _ => s.cpu.clone(),
                            })
                        });
                        let raw_trend = Signal::derive(move || {
                            report
                                .data
                                .with(|v| raw_text(v, &[&format!("/{trend_key}")]).unwrap_or_default())
                        });
                        let chip_tone = move || trend_chip_tone(&raw_trend.get());
                        view! {
                            <div class="af-v2-tile af-ov-trend">
                                <div class="af-ov-trend-head">
                                    <span>{move || tt(context, label)}</span>
                                    <span
                                        class="af-v2-chip af-v2-chip--sm af-ov-trend-chip"
                                        data-tone=chip_tone
                                    >
                                        {move || {
                                            let raw = raw_trend.get();
                                            if let Some(key) = trend_display_key(&raw) {
                                                tt(context, key)
                                            } else if !raw.is_empty() {
                                                tt(context, &raw)
                                            } else {
                                                tt(context, "Unavailable")
                                            }
                                        }}
                                    </span>
                                </div>
                                <Show
                                    when=move || pts.with(|p| !p.is_empty())
                                    fallback=move || view! {
                                        <p class="af-ov-trend-empty">
                                            {move || tt(context, "No 30-day history samples recorded for this metric.")}
                                        </p>
                                    }
                                >
                                    <div class="af-ov-trend-spark">
                                        <TimeSparkline
                                            points=pts
                                            label=label
                                            primary_label=label
                                            stroke="var(--af-v2-accent)"
                                            fill="var(--af-v2-area-1)"
                                            value_format=fmt
                                            time_format=ChartTimeFormat::Auto
                                            height=52.0
                                            show_references=false
                                            show_endpoints=true
                                            endpoint_month_names=true
                                        />
                                    </div>
                                </Show>
                            </div>
                        }
                    })
                    .collect_view()}
            </div>
            <Show
                when=move || report.data.with(|v| v["trend_summary"].as_str().is_some())
                fallback=move || {
                    view! {
                        <p class="af-ov-empty-note af-ov-capacity-empty">
                            {move || tt(
                                context,
                                "No capacity report available. Run an analysis to use measured host history.",
                            )}
                        </p>
                    }
                }
            >
                <p class="af-ov-analysis">
                    {move || report.data.with(|v| text(&crate::tabs::l10n::locale(context), v, &["/trend_summary"]))}
                </p>
                <dl class="af-v2-facts af-v2-facts--inline af-ov-capacity-facts">
                    <div>
                        <dt>{move || tt(context, "Predicted bottleneck")}</dt>
                        <dd>
                            {move || {
                                report.data.with(|v| {
                                    text(
                                        &crate::tabs::l10n::locale(context),
                                        v,
                                        &["/predicted_bottleneck"],
                                    )
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "Confidence score")}</dt>
                        <dd class="tabular-nums">
                            {move || {
                                report.data.with(|v| {
                                    text(
                                        &crate::tabs::l10n::locale(context),
                                        v,
                                        &["/confidence_score"],
                                    )
                                })
                            }}
                        </dd>
                    </div>
                </dl>
                {move || {
                    report.data.with(|v| {
                        let warnings: Vec<String> = list(v, &["/warnings"])
                            .into_iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect();
                        let recommendations: Vec<String> = list(v, &["/recommendations"])
                            .into_iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect();
                        view! {
                            {warnings
                                .into_iter()
                                .map(|s| {
                                    view! {
                                        <div class="af-v2-callout af-ov-capacity-callout" data-tone="warn">
                                            <div class="af-v2-callout-main">
                                                <Icon name=IconName::CircleAlert />
                                                <span>{s}</span>
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()}
                            {recommendations
                                .into_iter()
                                .map(|s| {
                                    view! {
                                        <div class="af-v2-callout af-ov-capacity-callout" data-tone="accent">
                                            <div class="af-v2-callout-main">
                                                <Icon name=IconName::Info />
                                                <span>{s}</span>
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()}
                        }
                    })
                }}
            </Show>
            <Show when=move || report.error.get().is_some()>
                <div role="status" class="af-v2-callout af-ov-inline-callout af-ov-capacity-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>{move || report.error.get().map(|e| tt(context, &e.message))}</span>
                    </div>
                </div>
            </Show>
            <Show when=move || !bandwidth.with(Value::is_null)>
                <div class="af-v2-tile af-ov-bw">
                    <div class="af-ov-bw-info">
                        <h4 class="af-ov-bw-k">{move || tt(context, "Bandwidth recommendation")}</h4>
                        <p class="af-ov-bw-v tabular-nums">
                            {move || {
                                bandwidth.with(|v| {
                                    tt_with(
                                        context,
                                        "RX {rx} KiB/s · TX {tx} KiB/s",
                                        &[
                                            (
                                                "rx",
                                                &text(
                                                    &crate::tabs::l10n::locale(context),
                                                    v,
                                                    &["/recommended_download_kbps"],
                                                ),
                                            ),
                                            (
                                                "tx",
                                                &text(
                                                    &crate::tabs::l10n::locale(context),
                                                    v,
                                                    &["/recommended_upload_kbps"],
                                                ),
                                            ),
                                        ],
                                    )
                                })
                            }}
                        </p>
                        {move || {
                            bandwidth
                                .with(|v| raw_text(v, &["/reasoning"]))
                                .map(|reason| {
                                    let localized = tt(context, &reason);
                                    view! { <p class="af-ov-bw-reason">{localized}</p> }
                                })
                        }}
                        <Show when=move || bandwidth.with(bandwidth_limits).is_none()>
                            <p role="status" class="af-ov-bw-invalid">
                                {move || tt(context, "Invalid bandwidth recommendation")}
                            </p>
                        </Show>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-tone="accent"
                        disabled=move || {
                            !context.is_admin()
                                || !context.can_write_area(crate::state::PeerArea::Network)
                                || busy.get()
                                || applying.get()
                                || bandwidth.with(bandwidth_limits).is_none()
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Network, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if !context.is_admin()
                                || !context.can_write_area(crate::state::PeerArea::Network)
                                || busy.get_untracked()
                                || applying.get_untracked()
                            {
                                return;
                            }
                            let Some(limits) = bandwidth.with_untracked(bandwidth_limits) else {
                                return;
                            };
                            let epoch = context.session_epoch.get_untracked();
                            let server_epoch = context.server_epoch.get_untracked();
                            let settings_grant =
                                context.area_revocation_epoch_untracked(PeerArea::Settings);
                            let network_grant =
                                context.area_revocation_epoch_untracked(PeerArea::Network);
                            apply_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                            let ticket = apply_ticket.get_untracked();
                            applying.set(true);
                            let mut apply_guard = crate::tabs::busy::BusyGuard::for_generation(
                                applying,
                                apply_ticket,
                                ticket,
                            );
                            bandwidth_feedback.set(None);
                            spawn_local(async move {
                                let result = ApiClient
                                    .fetch("/api/v1/admin/ai/bandwidth/apply", "POST", Some(&limits))
                                    .await;
                                if applying.is_disposed()
                                    || apply_ticket.try_get_untracked() != Some(ticket)
                                    || context.session_epoch.try_get_untracked() != Some(epoch)
                                    || context.server_epoch.try_get_untracked()
                                        != Some(server_epoch)
                                    || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                        != settings_grant
                                    || context.area_revocation_epoch_untracked(PeerArea::Network)
                                        != network_grant
                                    || !context.is_admin_untracked()
                                    || !context.can_read_area_untracked(PeerArea::Settings)
                                    || !context.can_write_area_untracked(PeerArea::Network)
                                {
                                    return;
                                }
                                match result {
                                    Ok(response) => {
                                        let ok = response.ok();
                                        let status = response.status();
                                        let body_text = response.text().await.unwrap_or_default();
                                        if applying.is_disposed()
                                            || apply_ticket.try_get_untracked() != Some(ticket)
                                            || context.session_epoch.try_get_untracked()
                                                != Some(epoch)
                                            || context.server_epoch.try_get_untracked()
                                                != Some(server_epoch)
                                            || context.area_revocation_epoch_untracked(
                                                PeerArea::Settings,
                                            ) != settings_grant
                                            || context.area_revocation_epoch_untracked(
                                                PeerArea::Network,
                                            ) != network_grant
                                            || !context.is_admin_untracked()
                                            || !context.can_read_area_untracked(PeerArea::Settings)
                                            || !context.can_write_area_untracked(PeerArea::Network)
                                        {
                                            return;
                                        }
                                        let payload = serde_json::from_str::<Value>(&body_text)
                                            .unwrap_or(Value::Null);
                                        let outcome = summarize_bandwidth_apply_outcome(
                                            context, ok, status, &payload, &body_text, &limits,
                                        );
                                        bandwidth_feedback.set(Some(outcome));
                                    }
                                    Err(failure)
                                        if matches!(
                                            failure.code.as_deref(),
                                            Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                                        ) =>
                                    {
                                        return;
                                    }
                                    Err(failure) => {
                                        let message = tt(context, &failure.message);
                                        bandwidth_feedback.set(Some(BandwidthApplyOutcome {
                                            message,
                                            is_error: true,
                                            is_partial_or_warning: false,
                                        }));
                                    }
                                }
                                apply_guard.release();
                            });
                        }
                    >
                        {move || {
                            tt(
                                context,
                                if applying.get() {
                                    "Applying bandwidth limits…"
                                } else {
                                    "Apply bandwidth limits"
                                },
                            )
                        }}
                    </button>
                </div>
                {move || {
                    bandwidth_feedback.get().map(|outcome| {
                        let role = outcome.aria_role();
                        let tone = outcome.callout_tone();
                        let icon = if outcome.is_error || outcome.is_partial_or_warning {
                            IconName::CircleAlert
                        } else {
                            IconName::Check
                        };
                        view! {
                            <div role=role class="af-v2-callout af-ov-capacity-callout" data-tone=tone>
                                <div class="af-v2-callout-main">
                                    <Icon name=icon />
                                    <span>{outcome.message}</span>
                                </div>
                            </div>
                        }
                    })
                }}
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bandwidth_applied_details_parse_applied_client_and_limits() {
        let req = json!({"download_kbps": 5000, "upload_kbps": 1200});
        assert_eq!(
            parse_bandwidth_applied_details(
                &json!({"applied_client": "qbittorrent", "download_kbps": 5000, "upload_kbps": 1200}),
                &req,
            ),
            (Some("qbittorrent".to_string()), Some(5000), Some(1200))
        );
        assert_eq!(
            parse_bandwidth_applied_details(&json!({"client": "transmission"}), &req),
            (Some("transmission".to_string()), Some(5000), Some(1200))
        );
        assert_eq!(
            parse_bandwidth_applied_details(&json!({}), &json!({})),
            (None, None, None)
        );
    }

    #[test]
    fn bandwidth_apply_outcome_surfaces_partial_failures_warnings_and_recovery_diagnostics() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            let req = json!({"download_kbps": 5000, "upload_kbps": 1200});

            let partial = summarize_bandwidth_apply_outcome(
                context,
                true,
                200,
                &json!({
                    "applied_client": "qbittorrent",
                    "partial_apply": true,
                    "warning": "setUploadLimit failed; download limit rollback succeeded",
                    "recovery_diagnostic": "Restored prior downloadLimit=409600",
                }),
                "",
                &req,
            );
            assert!(partial.is_error);
            assert!(partial.is_partial_or_warning);
            assert_eq!(partial.aria_role(), "alert");
            assert!(partial
                .message
                .contains("Bandwidth limits partially applied"));
            assert!(partial
                .message
                .contains("setUploadLimit failed; download limit rollback succeeded"));
            assert!(partial
                .message
                .contains("Restored prior downloadLimit=409600"));

            let failed_with_recovery = summarize_bandwidth_apply_outcome(
                context,
                false,
                502,
                &json!({
                    "error": "qBittorrent rejected setUploadLimit",
                    "warning": "Download limit rollback failed",
                    "recovery_error": "Transfer speed cap may remain altered at 5000 KiB/s",
                }),
                "",
                &req,
            );
            assert!(failed_with_recovery.is_error);
            assert!(failed_with_recovery.is_partial_or_warning);
            assert_eq!(failed_with_recovery.aria_role(), "alert");
            assert!(failed_with_recovery
                .message
                .contains("qBittorrent rejected setUploadLimit"));
            assert!(failed_with_recovery
                .message
                .contains("Download limit rollback failed"));
            assert!(failed_with_recovery
                .message
                .contains("Transfer speed cap may remain altered at 5000 KiB/s"));

            let clean = summarize_bandwidth_apply_outcome(
                context,
                true,
                200,
                &json!({
                    "applied_client": "qbittorrent",
                    "download_kbps": 5000,
                    "upload_kbps": 1200,
                }),
                "",
                &req,
            );
            assert!(!clean.is_error);
            assert!(!clean.is_partial_or_warning);
            assert_eq!(clean.aria_role(), "status");
            assert!(clean.message.contains("Bandwidth limits applied"));
            assert!(clean.message.contains("qbittorrent"));
            assert_eq!(clean.callout_tone(), "ok");
            assert_eq!(partial.callout_tone(), "warn");
            assert_eq!(failed_with_recovery.callout_tone(), "warn");

            let hard_fail = BandwidthApplyOutcome {
                message: "RPC error".into(),
                is_error: true,
                is_partial_or_warning: false,
            };
            assert_eq!(hard_fail.aria_role(), "alert");
            assert_eq!(hard_fail.callout_tone(), "bad");
        });
    }

    #[test]
    fn trend_chip_tone_maps_known_trends_to_v2_semantic_tones() {
        assert_eq!(trend_chip_tone("Stable"), Some("ok"));
        assert_eq!(trend_chip_tone(" increasing "), Some("warn"));
        assert_eq!(trend_chip_tone("CRITICAL"), Some("bad"));
        assert_eq!(trend_chip_tone("Decreasing"), None);
        assert_eq!(trend_chip_tone("Unknown"), None);
        assert_eq!(trend_chip_tone(""), None);
    }

    #[test]
    fn trend_display_key_normalizes_known_trends_to_sentence_case() {
        assert_eq!(trend_display_key("stable"), Some("Stable"));
        assert_eq!(trend_display_key(" increasing "), Some("Increasing"));
        assert_eq!(trend_display_key("CRITICAL"), Some("Critical"));
        assert_eq!(trend_display_key("decreasing"), Some("Decreasing"));
        assert_eq!(trend_display_key("custom"), None);
        assert_eq!(trend_display_key(""), None);
    }
}
