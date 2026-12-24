//! Administrator capacity predictions and bandwidth recommendations.
use crate::state::{app, use_api_typed_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::overview::telemetry::*;
use af_web_core::{
    api::ApiClient,
    charts::{ChartTimeFormat, ChartValueFormat},
    models::{
        api_assistant::{
            ApplyBandwidthRequest, BandwidthApplied, BandwidthApplyError, BandwidthRecommendation,
        },
        CapacitySample, ResourcePredictions,
    },
};
use af_web_ui::{Icon, IconName, TimeSparkline};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

/// The limits to apply, or `None` for a recommendation that must not be applied. Zero
/// means "unlimited" to the torrent clients.
fn bandwidth_limits(recommendation: &BandwidthRecommendation) -> Option<ApplyBandwidthRequest> {
    let upload_kbps = recommendation.recommended_upload_kbps;
    let download_kbps = recommendation.recommended_download_kbps;
    (upload_kbps > 0 && download_kbps > 0).then_some(ApplyBandwidthRequest {
        upload_kbps,
        download_kbps,
        client: None,
    })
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
struct BandwidthApplyOutcome {
    message: String,
    is_error: bool,
    is_partial: bool,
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
        if self.is_partial {
            "warn"
        } else if self.is_error {
            "bad"
        } else {
            "ok"
        }
    }
}

fn bandwidth_apply_outcome(
    context: crate::state::AppContext,
    status: u16,
    body: &str,
) -> BandwidthApplyOutcome {
    if (200..300).contains(&status) {
        let applied = tt(context, "Bandwidth limits applied");
        return match serde_json::from_str::<BandwidthApplied>(body) {
            Ok(receipt) => {
                let limits = receipt.download_kbps.zip(receipt.upload_kbps);
                let limits = limits.map(|(rx, tx)| limits_text(context, rx, tx));
                BandwidthApplyOutcome {
                    message: match (receipt.client.trim(), limits) {
                        ("", None) => applied,
                        ("", Some(limits)) => format!("{applied} ({limits})"),
                        (client, None) => format!("{applied} ({client})"),
                        (client, Some(limits)) => format!("{applied} ({client}: {limits})"),
                    },
                    is_error: false,
                    is_partial: false,
                }
            }
            Err(error) => BandwidthApplyOutcome {
                message: format!("{applied} — Invalid API response: {error}"),
                is_error: true,
                is_partial: true,
            },
        };
    }

    let http_failure = || {
        tt_with(
            context,
            "Bandwidth apply failed (HTTP {status})",
            &[("status", &status.to_string())],
        )
    };
    let (reason, is_partial) = match serde_json::from_str::<BandwidthApplyError>(body) {
        Ok(failure) if failure.message.trim().is_empty() => (http_failure(), failure.partial_apply),
        Ok(failure) => (tt(context, failure.message.trim()), failure.partial_apply),
        // A proxy between the browser and the server answers in plain text or HTML.
        Err(_) if body.trim().is_empty() => (http_failure(), false),
        Err(_) => (body.trim().to_string(), false),
    };
    BandwidthApplyOutcome {
        message: if is_partial {
            format!(
                "{} — {reason}",
                tt(context, "Bandwidth limits partially applied")
            )
        } else {
            reason
        },
        is_error: true,
        is_partial,
    }
}

fn limits_text(context: crate::state::AppContext, download_kbps: i64, upload_kbps: i64) -> String {
    tt_with(
        context,
        "RX {rx} KiB/s · TX {tx} KiB/s",
        &[
            ("rx", &download_kbps.to_string()),
            ("tx", &upload_kbps.to_string()),
        ],
    )
}

#[component]
pub(in crate::tabs::overview) fn CapacityPredictions() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let report = use_api_typed_when::<ResourcePredictions>(
        can_read_settings,
        Signal::stored("/api/v1/admin/ai/predictions".to_string()),
    );
    let history_30d = use_api_typed_when::<Vec<CapacitySample>>(
        can_read_settings,
        Signal::stored(capacity_history_url()),
    );
    let capacity_series =
        Memo::new(move |_| history_30d.data.with(|buckets| capacity_history(buckets)));
    let busy = RwSignal::new(false);
    let applying = RwSignal::new(false);
    let action_ticket = RwSignal::new(0u64);
    let apply_ticket = RwSignal::new(0u64);
    let bandwidth = RwSignal::new(None::<BandwidthRecommendation>);
    let limits = Memo::new(move |_| bandwidth.with(|advice| bandwidth_limits(advice.as_ref()?)));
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
        bandwidth.set(None);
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
                                    .post_typed::<ResourcePredictions>(
                                        "/api/v1/admin/ai/predictions/analyze",
                                        None,
                                    )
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
                                    Ok(predictions) => report.commit(predictions),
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
                                    .post_typed::<BandwidthRecommendation>(
                                        "/api/v1/admin/ai/bandwidth/analyze",
                                        None,
                                    )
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
                                    Ok(advice) => bandwidth.set(Some(advice)),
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
                    ("CPU trend", "cpu", ChartValueFormat::Percent),
                    ("Memory trend", "memory", ChartValueFormat::Percent),
                    ("Disk I/O trend", "disk", ChartValueFormat::BytesPerSec),
                    ("Network trend", "network", ChartValueFormat::BytesPerSec),
                ]
                    .into_iter()
                    .map(|(label, series_kind, fmt)| {
                        let pts = Signal::derive(move || {
                            capacity_series.with(|s| match series_kind {
                                "memory" => s.memory.clone(),
                                "disk" => s.disk_io.clone(),
                                "network" => s.network.clone(),
                                _ => s.cpu.clone(),
                            })
                        });
                        let raw_trend = Signal::derive(move || {
                            report.data.with(|report| {
                                match series_kind {
                                    "memory" => &report.memory_trend,
                                    "disk" => &report.disk_io_trend,
                                    "network" => &report.network_trend,
                                    _ => &report.cpu_trend,
                                }
                                .trim()
                                .to_string()
                            })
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
                when=move || report.data.with(|report| !report.trend_summary.is_empty())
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
                    {move || report.data.with(|report| tt(context, report.trend_summary.trim()))}
                </p>
                <dl class="af-v2-facts af-v2-facts--inline af-ov-capacity-facts">
                    <div>
                        <dt>{move || tt(context, "Predicted bottleneck")}</dt>
                        <dd>
                            {move || {
                                report.data.with(|report| {
                                    label(
                                        &crate::tabs::l10n::locale(context),
                                        &report.predicted_bottleneck,
                                    )
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "Confidence score")}</dt>
                        <dd class="tabular-nums">
                            {move || {
                                let score = report
                                    .data
                                    .with(|report| report.confidence_score.map(|score| score.to_string()));
                                label(
                                    &crate::tabs::l10n::locale(context),
                                    &score.unwrap_or_default(),
                                )
                            }}
                        </dd>
                    </div>
                </dl>
                {move || {
                    report.data.with(|report| {
                        view! {
                            {report
                                .warnings
                                .iter()
                                .cloned()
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
                            {report
                                .recommendations
                                .iter()
                                .cloned()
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
            <Show when=move || bandwidth.with(Option::is_some)>
                <div class="af-v2-tile af-ov-bw">
                    <div class="af-ov-bw-info">
                        <h4 class="af-ov-bw-k">{move || tt(context, "Bandwidth recommendation")}</h4>
                        <p class="af-ov-bw-v tabular-nums">
                            {move || {
                                bandwidth.with(|advice| {
                                    advice.as_ref().map(|advice| {
                                        limits_text(
                                            context,
                                            advice.recommended_download_kbps,
                                            advice.recommended_upload_kbps,
                                        )
                                    })
                                })
                            }}
                        </p>
                        {move || {
                            bandwidth
                                .with(|advice| Some(advice.as_ref()?.reasoning.trim().to_string()))
                                .filter(|reason| !reason.is_empty())
                                .map(|reason| {
                                    let localized = tt(context, &reason);
                                    view! { <p class="af-ov-bw-reason">{localized}</p> }
                                })
                        }}
                        <Show when=move || limits.with(Option::is_none)>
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
                                || limits.with(Option::is_none)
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
                            let Some(body) = limits
                                .get_untracked()
                                .and_then(|limits| serde_json::to_value(limits).ok())
                            else {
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
                                    .fetch("/api/v1/admin/ai/bandwidth/apply", "POST", Some(&body))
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
                                        let outcome =
                                            bandwidth_apply_outcome(context, status, &body_text);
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
                                            is_partial: false,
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
                        let icon = if outcome.is_error {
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

    #[test]
    fn a_recommendation_without_both_limits_cannot_be_applied() {
        let advice = |recommended_upload_kbps, recommended_download_kbps| BandwidthRecommendation {
            recommended_upload_kbps,
            recommended_download_kbps,
            reasoning: String::new(),
            confidence: None,
            swarm_health: String::new(),
            suggestions: Vec::new(),
        };
        let limits = bandwidth_limits(&advice(100, 200)).unwrap();
        assert_eq!((limits.upload_kbps, limits.download_kbps), (100, 200));
        for invalid in [advice(0, 200), advice(100, 0), advice(-1, 200)] {
            assert_eq!(bandwidth_limits(&invalid), None);
        }
    }
}
