//! System overview, history controls, and service topology.
mod hardware;
mod live;
mod processes;
mod service_health;
mod telemetry;
mod widgets;

use self::hardware::HardwareProfile;
use self::live::LiveTelemetry;
use self::processes::TopProcesses;
use self::service_health::ServiceHealth;
pub(crate) use self::telemetry::Sample;
use self::telemetry::*;
use self::widgets::{CapacityPredictions, DataUsageHistory, StorageGpuTelemetry, TelemetrySummary};
use super::contracts::{grid_resource, TopologyEnvelope};
use crate::state::{app, use_api_typed, TabId};
use crate::tabs::l10n::{tt, tt_with};
use af_web_core::{
    charts::{lttb, Point},
    models::{HardwareReport, MetricsHistoryRow},
    topology::{is_failing_service, is_service_exception},
    ws::ConnectionState,
};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};

fn telemetry_status_tone(state: ConnectionState) -> Option<&'static str> {
    match state {
        ConnectionState::Connected => None,
        _ => Some("warn"),
    }
}

fn telemetry_status_key(state: ConnectionState) -> &'static str {
    match state {
        ConnectionState::Connected => "Overview.liveTelemetry",
        ConnectionState::Offline => "Telemetry offline",
        ConnectionState::Fallback => "Degraded telemetry",
        ConnectionState::Reconnecting => "Reconnecting telemetry",
        ConnectionState::Connecting => "Connecting telemetry",
    }
}

fn format_exception_list(items: &[String]) -> String {
    let head = items.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > 5 {
        format!("{head} (+{})", items.len() - 5)
    } else {
        head
    }
}

fn append_topology_nodes(services: &mut Vec<(String, Value)>, topology: &Value) {
    for node in list(topology, &["/nodes"]) {
        if let Some(id) = telemetry::raw_text(&node, &["/id"]) {
            if let Some((_, info)) = services.iter_mut().find(|(key, _)| *key == id) {
                if let Some(fields) = info.as_object_mut() {
                    for key in ["service_id", "group", "details"] {
                        if let Some(value) = node.get(key) {
                            fields.insert(key.into(), value.clone());
                        }
                    }
                }
            } else {
                services.push((id, node));
            }
        }
    }
}

#[component]
pub fn OverviewTab() -> impl IntoView {
    let context = app();
    let window = RwSignal::new(TelemetryWindow::from_url_or_default());
    let hardware = use_api_typed::<HardwareReport>(Signal::derive(|| {
        "/api/v1/auth/system/hardware".to_string()
    }));
    let topology = grid_resource(use_api_typed::<TopologyEnvelope>(Signal::derive(|| {
        "/api/v1/auth/system/topology".to_string()
    })));
    let history = use_api_typed::<Vec<MetricsHistoryRow>>(Signal::derive(move || {
        context.history_revision.track();
        window.get().history_url()
    }));
    Effect::new(move |_| {
        context.history_revision.track();
        topology.refresh();
    });
    let samples = Memo::new(move |_| {
        let persisted = history
            .data
            .with(|rows| rows.iter().filter_map(Sample::stored).collect());
        merge_samples(persisted, context.live_samples.get(), window.get())
    });
    let points = move |key: &str| {
        let points: Vec<Point> = samples.with(|samples| {
            samples
                .iter()
                .filter_map(|s| s.metric(key).map(|y| Point { x: s.at, y }))
                .collect()
        });
        lttb(&points, 600)
    };
    let cpu_points = Signal::from(Memo::new(move |_| points("cpu")));
    let memory_points = Signal::from(Memo::new(move |_| points("memory")));
    let rx_points = Signal::from(Memo::new(move |_| points("rx")));
    let tx_points = Signal::from(Memo::new(move |_| points("tx")));
    let read_points = Signal::from(Memo::new(move |_| points("read")));
    let write_points = Signal::from(Memo::new(move |_| points("write")));
    let cpu = Signal::derive(move || {
        context
            .metrics
            .with(|metrics| Some(metrics.as_ref()?.cpu_usage))
    });
    let memory = Signal::derive(move || {
        context
            .metrics
            .with(|metrics| metrics.as_ref()?.memory.used_pct())
    });
    let services = Memo::new(move |_| {
        // The topology map takes JSON, and its inspector prints it: pass only public
        // operational fields.
        let mut services = context.services.with(|inventory| {
            inventory
                .iter()
                .flatten()
                .map(|(name, service)| {
                    let job_status = if is_failing_service(service) {
                        "failed"
                    } else {
                        service.job_status.as_str()
                    };
                    let node = json!({
                        "status": service.status,
                        "version": service.version,
                        "uptime": service.uptime,
                        "job_status": job_status,
                    });
                    (name.clone(), node)
                })
                .collect::<Vec<_>>()
        });
        append_topology_nodes(&mut services, &topology.data.get());
        services.into_iter().map(|(id,v)| {
            let job_status = if is_service_exception(&v) { json!("failed") } else { v["job_status"].clone() };
            let info = json!({"service_id":v["service_id"],"details":v["details"],"status":v["status"],"version":v["version"],"uptime":v["uptime"],"health":v["health"],"job_status":job_status,"degraded_components":v["degraded_components"]});
            (id,info)
        }).collect::<Vec<_>>()
    });
    let service_exceptions = Memo::new(move |_| {
        services.with(|rows| {
            rows.iter()
                .filter(|(_, v)| is_service_exception(v))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        })
    });
    let processes = Signal::derive(move || {
        context.metrics.with(|metrics| {
            metrics
                .as_ref()
                .map(|metrics| process_rows(&metrics.processes))
                .unwrap_or_default()
        })
    });
    view! {
        <section class="af-page af-overview" data-ui="v2">
            <header class="af-ov-intro">
                <div class="af-ov-intro-copy">
                    <p class="af-ov-eyebrow">
                        {move || tt(context, "AetherNexus / System pulse")}
                    </p>
                    <h2 class="af-ov-title">
                        {move || tt(context, "Tabs.overviewHeading")}
                    </h2>
                    <p class="af-ov-lede">
                        {move || {
                            hardware.data.with(|report| {
                                label(&crate::tabs::l10n::locale(context), cpu_model(report))
                            })
                        }}
                    </p>
                </div>
                <div class="af-ov-intro-actions">
                    <span class="af-ov-live-note">
                        <span
                            class="af-v2-dot"
                            data-tone=move || telemetry_status_tone(context.connection.get())
                            aria-hidden="true"
                        ></span>
                        <span>
                            {move || tt(context, telemetry_status_key(context.connection.get()))}
                        </span>
                    </span>
                    <button
                        type="button"
                        class="af-v2-btn shrink-0"
                        data-testid="overview-configure-button"
                        on:click=move |_| context.navigate_to_subtab(TabId::Settings, "appearance")
                    >
                        <Icon name=IconName::SlidersHorizontal />
                        <span>{move || tt(context, "Configure")}</span>
                    </button>
                </div>
            </header>
            <Show when=move || !service_exceptions.with(Vec::is_empty)>
                <div
                    role="alert"
                    class="af-v2-callout"
                    data-tone="bad"
                    data-testid="overview-service-exception-banner"
                >
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <div class="af-v2-callout-content">
                            <p class="af-v2-callout-title">
                                {move || {
                                    let count = service_exceptions.with(Vec::len);
                                    tt_with(
                                        context,
                                        "{count} services require attention",
                                        &[("count", &count.to_string())],
                                    )
                                }}
                            </p>
                            <p class="af-v2-callout-body af-v2-callout-body--mono">
                                {move || service_exceptions.with(|items| format_exception_list(items))}
                            </p>
                        </div>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm shrink-0"
                        data-tone="danger"
                        data-testid="overview-triage-services-button"
                        on:click=move |_| context.navigate_to_subtab(TabId::Services, "attention")
                    >
                        <span>{move || tt(context, "Triage in Services")}</span>
                        <Icon name=IconName::ChevronRight />
                    </button>
                </div>
            </Show>
            <Show when=move || context.live_error.with(Option::is_some)>
                <div
                    role="alert"
                    class="af-v2-callout"
                    data-tone="warn"
                    data-testid="overview-live-error"
                >
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <span>
                            {move || context.live_error.get().map(|error| {
                                tt_with(context, "Live updates could not be read: {reason}", &[("reason", &error.reason)])
                            })}
                        </span>
                    </div>
                </div>
            </Show>
            <Show when=move || context.metrics.with(Option::is_none)>
                <div role="status" class="af-v2-callout" data-tone="warn">
                    <div class="af-v2-callout-main">
                        <Icon name=IconName::CircleAlert />
                        <div class="af-v2-callout-content">
                            <h3 class="af-v2-callout-title">
                                {move || tt(
                                    context,
                                    match context.connection.get() {
                                        ConnectionState::Offline => "Telemetry offline",
                                        ConnectionState::Fallback => "Degraded telemetry",
                                        ConnectionState::Reconnecting => "Reconnecting telemetry",
                                        _ => "Connecting telemetry",
                                    },
                                )}
                            </h3>
                            <p class="af-v2-callout-body">
                                {move || tt(
                                    context,
                                    "Waiting for a measured system snapshot. History and service health remain available.",
                                )}
                            </p>
                        </div>
                    </div>
                </div>
            </Show>
            <HardwareProfile hardware />
            <TelemetrySummary
                cpu
                memory
                cpu_points
                memory_points
                rx_points
                tx_points
                read_points
                write_points
                samples
                window
                hardware
            />
            <LiveTelemetry samples window history />
            <div class="af-ov-row">
                <StorageGpuTelemetry />
            </div>
            <ServiceHealth services topology />
            <div
                class="af-ov-row"
                class:af-ov-row--single=move || !context.show_transfer_history.get()
            >
                <Show when=move || context.show_transfer_history.get()>
                    <DataUsageHistory />
                </Show>
                <TopProcesses processes />
            </div>
            <Show when=move || context.is_admin()>
                <crate::tabs::GrantInvalidationBoundary areas=&[crate::state::PeerArea::Settings]>
                    <CapacityPredictions />
                </crate::tabs::GrantInvalidationBoundary>
            </Show>
        </section>
    }
}
