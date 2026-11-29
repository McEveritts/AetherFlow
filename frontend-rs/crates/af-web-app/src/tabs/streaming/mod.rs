//! Live streaming, canonical history, and administrative subtab orchestration.
use self::common::*;
use self::types::*;
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::contracts;
use crate::tabs::l10n::{tt, tt_with, TabPanel, TabsBar};
use af_web_ui::SkeletonBox;
use leptos::prelude::*;
use serde_json::Value;
mod administration;
mod analytics;
mod common;
mod connections;
mod history;
mod imports;
mod live;
mod portability;
mod reconciliation;
mod types;
use administration::HistoryAdministration;
use analytics::{DashboardDistributions, ImportedEstimates};
use connections::StreamingServerSettings;
use history::CanonicalHistory;
use live::{ActiveSessions, DemoTelemetryBanner, ProviderCards, StreamingDetails};
#[component]
pub fn StreamingTab() -> impl IntoView {
    let context = app();
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let active = RwSignal::new("live".to_owned());
    let window = RwSignal::new("30".to_string());
    let play_method = RwSignal::new("all".to_string());
    let media_type = RwSignal::new("all".to_string());
    let dashboard = use_api_when(
        can_read_services,
        Signal::derive(move || {
            format!(
                "/api/v1/auth/streaming/dashboard?window={}&playMethod={}&mediaType={}",
                window.get(),
                play_method.get(),
                media_type.get()
            )
        }),
    );
    let poll = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        5000,
        move || {
            let visible = web_sys::window()
                .and_then(|w| w.document())
                .is_none_or(|d| !d.hidden());
            if visible
                && context.can_read_area_untracked(PeerArea::Services)
                && active.with_untracked(|tab| tab == "live")
                && !dashboard.loading.get_untracked()
            {
                dashboard.refresh();
            }
        },
    )));
    on_cleanup(move || poll.set_value(None));
    let detail = RwSignal::new(Value::Null);
    let detail_open = RwSignal::new(false);
    let config = RwSignal::new(ProviderStatus::default());
    let config_open = RwSignal::new(false);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        detail_open.set(false);
        config_open.set(false);
        detail.set(Value::Null);
    });
    let inspect = Callback::new(move |row: Value| {
        let mut full = row.clone();
        if let Some(extra) = dashboard.data.with_untracked(|d| {
            let id = text(&row, "id");
            contracts::decode::<Dashboard>(d)
                .analytics
                .recent_history
                .into_iter()
                .find(|record| !id.is_empty() && record.id.to_string() == id)
                .and_then(|record| serde_json::to_value(record).ok())
        }) {
            full = extra;
            if let (Some(target), Some(source)) = (full.as_object_mut(), row.as_object()) {
                target.extend(source.clone());
            }
        }
        detail.set(full);
        detail_open.set(true);
    });
    let changed = Callback::new(move |(): ()| {
        if context.can_read_area_untracked(PeerArea::Services) {
            dashboard.refresh();
        }
        context.history_revision.update(|n| *n += 1);
    });
    let servers = Signal::derive(move || {
        dashboard
            .data
            .with(|d| contracts::decode::<Dashboard>(d).servers)
    });
    view! {
        <section class="af-page af-streaming">
            <header class="af-page-intro af-page-intro-plain">
                <div class="min-w-0">
                    <h2 class="af-page-title">
                        {move || tt(context, "Tabs.streamingHeading")}
                    </h2>
                    <p class="af-page-lede">
                        {move || tt(context, "Live playback and canonical playback history.")}
                    </p>
                </div>
                <div class="af-actions">
                    <button
                        class="af-btn"
                        disabled=move || dashboard.loading.get() || !can_read_services.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if context.can_read_area_untracked(PeerArea::Services) {
                                dashboard.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh live sessions")
                    >
                        {move || tt(context, "Common.refresh")}
                    </button>
                </div>
            </header>
            <TabsBar
                id_prefix="streaming"
                active
                tabs=Signal::derive(move || {
                    let mut tabs = vec![
                        ("live".into(), tt(context, "Active playback sessions")),
                        ("history".into(), tt(context, "Canonical playback history")),
                    ];
                    if context.is_admin() {
                        tabs.push(("administration".into(), tt(context, "History administration")));
                    }
                    tabs
                })
            />
            <Show when=move || !can_read_services.get()>
                <p role="status" class="af-notice af-notice-warn">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Services, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            {move || {
                dashboard
                    .error
                    .get()
                    .map(|e| {
                        view! {
                            <p role="alert" class="af-notice af-notice-danger">
                                {move || tt_with(context, "Live telemetry: {error}", &[("error", &(e.message).to_string())])}
                            </p>
                        }
                    })
            }}
            <Show when=move || {
                active.with(|tab| tab == "live")
                    && dashboard.loading.get()
                    && dashboard.data.with(Value::is_null)
                    && dashboard.error.with(Option::is_none)
            }>
                <SkeletonBox class="h-32" />
            </Show>
            <TabPanel id_prefix="streaming" id=Signal::derive(move || active.get())>
                <Show when=move || active.get() == "live">
                    <div class="space-y-6">
                    <ActiveSessions dashboard servers on_inspect=inspect />
                    <Show when=move || !servers.with(Vec::is_empty)>
                        <details>
                            <summary class="af-disclosure">
                                {move || servers.with(|servers| tt_with(context, "Provider connections · {connected}/{total} connected", &[
                                    ("connected", &servers.iter().filter(|s| s.status == "connected").count().to_string()),
                                    ("total", &servers.len().to_string()),
                                ]))}
                            </summary>
                            <ProviderCards servers config config_open />
                        </details>
                    </Show>
                    <DemoTelemetryBanner dashboard servers on_changed=changed />
                    <DashboardDistributions dashboard>
                        <div class="grid sm:grid-cols-3 gap-x-6 gap-y-4 mb-4" role="group" aria-label=move || tt(context, "Telemetry filters")>
                            <label class="block min-w-0 text-xs text-slate-400">
                                <span class="block mb-1.5">{move || tt(context, "Estimate window ")}</span>
                                <select
                                    class="af-input w-full"
                                    prop:value=move || window.get()
                                    on:change=move |e| window.set(event_target_value(&e))
                                >
                                    <option value="7">{move || tt(context, "7 days")}</option>
                                    <option value="30">{move || tt(context, "30 days")}</option>
                                    <option value="90">{move || tt(context, "90 days")}</option>
                                    <option value="all">{move || tt(context, "All time")}</option>
                                </select>
                            </label>
                            <label class="block min-w-0 text-xs text-slate-400">
                                <span class="block mb-1.5">{move || tt(context, "Play method")}</span>
                                <select
                                    class="af-input w-full"
                                    prop:value=move || play_method.get()
                                    on:change=move |e| play_method.set(event_target_value(&e))
                                >
                                    <option value="all">{move || tt(context, "All Methods")}</option>
                                    <option value="DirectPlay">{move || tt(context, "Direct Play")}</option>
                                    <option value="DirectStream">{move || tt(context, "Direct Stream")}</option>
                                    <option value="Transcode">{move || tt(context, "Transcode")}</option>
                                    <option value="Unknown">{move || tt(context, "Unknown")}</option>
                                </select>
                            </label>
                            <label class="block min-w-0 text-xs text-slate-400">
                                <span class="block mb-1.5">{move || tt(context, "Media type")}</span>
                                <select
                                    class="af-input w-full"
                                    prop:value=move || media_type.get()
                                    on:change=move |e| media_type.set(event_target_value(&e))
                                >
                                    <option value="all">{move || tt(context, "All Media")}</option>
                                    <option value="Movie">{move || tt(context, "Movies")}</option>
                                    <option value="Episode">{move || tt(context, "Episodes")}</option>
                                    <option value="Audio">{move || tt(context, "Audio")}</option>
                                </select>
                            </label>
                        </div>
                    </DashboardDistributions>
                    </div>
                </Show>
                <Show when=move || active.get() == "history">
                    <div class="space-y-6">
                    <CanonicalHistory on_inspect=inspect />
                    <ImportedEstimates dashboard window />
                    </div>
                </Show>
                <Show when=move || active.get() == "administration" && context.is_admin()>
                    <HistoryAdministration servers on_changed=changed />
                </Show>
            </TabPanel>
            <StreamingDetails
                open=detail_open
                session=detail
                servers
                on_changed=Callback::new(move |()| dashboard.refresh())
            />
            <Show when=move || context.is_admin()>
                <StreamingServerSettings open=config_open server=config on_changed=changed />
            </Show>
        </section>
    }
}
