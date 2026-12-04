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
use super::contracts::{grid_resource, use_api_typed, HardwareEnvelope, TopologyEnvelope};
use crate::state::{app, json_rows, use_api, TabId};
use crate::tabs::l10n::{tt, tt_with};
use af_web_core::{
    charts::{lttb, Point},
    topology::is_service_exception,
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
    let hardware = grid_resource(use_api_typed::<HardwareEnvelope>(Signal::derive(|| {
        "/api/v1/auth/system/hardware".to_string()
    })));
    let hardware_view = Memo::new(move |_| hardware_profile(&hardware.data.get()));
    let topology = grid_resource(use_api_typed::<TopologyEnvelope>(Signal::derive(|| {
        "/api/v1/auth/system/topology".to_string()
    })));
    let history = use_api(Signal::derive(move || {
        context.history_revision.track();
        window.get().history_url()
    }));
    Effect::new(move |_| {
        context.history_revision.track();
        topology.refresh();
    });
    let samples = Memo::new(move |_| {
        let data = history.data.get();
        let persisted: Vec<_> = json_rows(&data)
            .iter()
            .filter_map(|v| Sample::parse(v, false))
            .collect();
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
    let cpu = Signal::derive(move || context.metrics.with(metrics_cpu));
    let memory = Signal::derive(move || context.metrics.with(metrics_memory));
    let services = Memo::new(move |_| {
        let live = context.services.get();
        let source = if live.is_null() {
            context.metrics.get()["services"].clone()
        } else {
            live
        };
        let mut services: Vec<(String, Value)> = if let Some(object) = source.as_object() {
            object
                .iter()
                .map(|(id, v)| (id.clone(), v.clone()))
                .collect()
        } else {
            json_rows(&source)
                .into_iter()
                .map(|v| {
                    (
                        text(&crate::tabs::l10n::locale(context), &v, &["/id", "/name"]),
                        v,
                    )
                })
                .collect()
        };
        append_topology_nodes(&mut services, &topology.data.get());
        // The topology inspector prints its input: pass only public operational fields.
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
        let mut rows = context.metrics.with(|v| {
            list(v, &["/processes"])
                .into_iter()
                .map(process_row)
                .collect::<Vec<_>>()
        });
        rows.sort_by(|a, b| {
            number(b, &["/cpu"])
                .unwrap_or_default()
                .total_cmp(&number(a, &["/cpu"]).unwrap_or_default())
        });
        rows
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
                        {move || hardware_view.with(|v| text(&crate::tabs::l10n::locale(context), v, &["/cpu/model"]))}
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
            <Show when=move || !context.metrics.with(Value::is_object)>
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
            <HardwareProfile hardware hardware_view />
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
                hardware_view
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_topology_ids_do_not_create_localized_phantom_nodes() {
        for locale in ["fr", "zh"] {
            let topology = json!({"nodes":[
                {"name":"missing id"}, {"id":"  "}, {"id":" valid-service "}
            ]});
            assert_ne!(text(locale, &topology["nodes"][0], &["/id"]), "Unavailable");
            let mut services = vec![];
            append_topology_nodes(&mut services, &topology);
            assert_eq!(services.len(), 1, "{locale}");
            assert_eq!(services[0].0, "valid-service");
        }
    }

    #[test]
    fn telemetry_status_note_reflects_connection_state() {
        assert_eq!(telemetry_status_tone(ConnectionState::Connected), None);
        assert_eq!(
            telemetry_status_key(ConnectionState::Connected),
            "Overview.liveTelemetry"
        );
        for (state, key) in [
            (ConnectionState::Offline, "Telemetry offline"),
            (ConnectionState::Fallback, "Degraded telemetry"),
            (ConnectionState::Reconnecting, "Reconnecting telemetry"),
            (ConnectionState::Connecting, "Connecting telemetry"),
        ] {
            assert_eq!(telemetry_status_tone(state), Some("warn"));
            assert_eq!(telemetry_status_key(state), key);
        }
    }

    #[test]
    fn exception_list_caps_at_five_with_overflow_count() {
        assert_eq!(format_exception_list(&[]), "");
        let two = vec!["sonarr.service".into(), "prowlarr.service".into()];
        assert_eq!(
            format_exception_list(&two),
            "sonarr.service, prowlarr.service"
        );
        let seven: Vec<String> = (1..=7).map(|i| format!("svc-{i}")).collect();
        assert_eq!(
            format_exception_list(&seven),
            "svc-1, svc-2, svc-3, svc-4, svc-5 (+2)"
        );
    }
}
