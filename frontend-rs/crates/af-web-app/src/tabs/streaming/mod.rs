//! Live streaming, canonical history, and administrative subtab orchestration.
use self::common::*;
use self::types::*;
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::contracts;
use crate::tabs::l10n::{fmt_time_smart, tt, tt_with, TabPanel, TabsBar};
use af_web_ui::{Icon, IconName, SkeletonBox};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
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
use live::{
    ActiveSessions, DemoTelemetryBanner, LibraryOverview, ProviderConnections,
    ScheduledTasksSection, StreamingDetails,
};

/// Returns `true` when a horizontal scroll strip overflows its visible width and
/// has not yet been scrolled to the trailing edge (FC3-M4 / OC3-F1 / NC3-6).
fn has_trailing_overflow(scroll_width: i32, client_width: i32, scroll_left: i32) -> bool {
    client_width > 0
        && scroll_width > client_width + 1
        && scroll_left.saturating_add(client_width) < scroll_width - 1
}

/// Resolves the live dashboard's last-updated timestamp, preferring `liveSummary.updatedAt`
/// and falling back to the top-level `updatedAt`.
fn resolved_updated_at(dashboard: &Dashboard) -> Option<&str> {
    let summary = dashboard.live_summary.updated_at.trim();
    if !summary.is_empty() {
        return Some(summary);
    }
    let top = dashboard.updated_at.trim();
    if !top.is_empty() {
        return Some(top);
    }
    None
}

/// Projects backend [`ProviderStatus`] entries to UI-rendered fields only,
/// dropping volatile flattened `extra` keys (such as `lastConnectedAt`).
fn project_servers(servers: &[ProviderStatus]) -> Vec<ProviderStatusView> {
    servers.iter().map(ProviderStatus::ui_projection).collect()
}

#[component]
pub fn StreamingTab() -> impl IntoView {
    let context = app();
    let can_read_services_memo = Memo::new(move |_| context.can_read_area(PeerArea::Services));
    let can_read_services: Signal<bool> = can_read_services_memo.into();
    let active = RwSignal::new("live".to_owned());
    let window = RwSignal::new("30".to_string());
    let play_method = RwSignal::new("all".to_string());
    let media_type = RwSignal::new("all".to_string());
    let dashboard_url = Memo::new(move |_| {
        format!(
            "/api/v1/auth/streaming/dashboard?window={}&playMethod={}&mediaType={}",
            window.get(),
            play_method.get(),
            media_type.get()
        )
    });
    let dashboard = use_api_when(can_read_services, dashboard_url);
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
    let decoded_dashboard = Memo::new(move |_| dashboard.data.with(contracts::decode::<Dashboard>));
    let inspect = Callback::new(move |row: Value| {
        let mut full = row.clone();
        let id = text(&row, "id");
        if !id.is_empty() {
            if let Some(extra) = dashboard.data.with_untracked(|data| {
                data["analytics"]["recentHistory"]
                    .as_array()?
                    .iter()
                    .find(|record| text(record, "id") == id)
                    .cloned()
            }) {
                full = extra;
                if let (Some(target), Some(source)) = (full.as_object_mut(), row.as_object()) {
                    target.extend(source.clone());
                }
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
    let configure_server = Callback::new(move |server: ProviderStatus| {
        config.set(server);
        config_open.set(true);
    });
    let servers_view_memo =
        Memo::new(move |_| decoded_dashboard.with(|d| project_servers(&d.servers)));
    let servers_memo = Memo::new(move |_| {
        servers_view_memo.with(|list| {
            list.iter()
                .map(ProviderStatusView::to_provider_status)
                .collect::<Vec<_>>()
        })
    });
    let servers: Signal<Vec<ProviderStatus>> = servers_memo.into();
    let streaming_tabs = Memo::new(move |_| {
        let mut tabs = vec![
            ("live".into(), tt(context, "Live")),
            ("history".into(), tt(context, "History")),
        ];
        if context.is_admin() {
            tabs.push(("administration".into(), tt(context, "Administration")));
        }
        tabs
    });
    let tabs_wrap = NodeRef::<leptos::html::Div>::new();
    let tabs_overflow = RwSignal::new(false);
    let tab_listeners = StoredValue::new_local(Vec::<EventListener>::new());
    let tab_settle = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    let tab_observer = StoredValue::new_local(
        None::<(web_sys::ResizeObserver, Closure<dyn FnMut(js_sys::Array)>)>,
    );
    let sync_tabs_overflow = move || {
        let overflows = tabs_wrap
            .get_untracked()
            .and_then(|wrap| wrap.query_selector("[role='tablist']").ok().flatten())
            .is_some_and(|el| {
                has_trailing_overflow(el.scroll_width(), el.client_width(), el.scroll_left())
            });
        if tabs_overflow.get_untracked() != overflows {
            tabs_overflow.set(overflows);
        }
    };
    Effect::new(move |_| {
        context.locale.track();
        context.sidebar_pinned.track();
        let _ = context.is_admin();
        let Some(wrap) = tabs_wrap.get() else {
            return;
        };
        sync_tabs_overflow();
        tab_settle.set_value(Some(gloo_timers::callback::Timeout::new(0, move || {
            sync_tabs_overflow();
        })));
        tab_observer.update_value(|existing| {
            if let Some((observer, _)) = existing.take() {
                observer.disconnect();
            }
        });
        let mut listeners = Vec::new();
        if let Ok(Some(tablist)) = wrap.query_selector("[role='tablist']") {
            let callback =
                Closure::<dyn FnMut(js_sys::Array)>::new(move |_entries: js_sys::Array| {
                    sync_tabs_overflow();
                });
            if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
                observer.observe(&tablist);
                observer.observe(&wrap);
                tab_observer.set_value(Some((observer, callback)));
            }
            let target: web_sys::EventTarget = tablist.unchecked_into();
            listeners.push(EventListener::new(&target, "scroll", move |_| {
                sync_tabs_overflow();
            }));
        }
        if let Some(window) = web_sys::window() {
            listeners.push(EventListener::new(&window, "resize", move |_| {
                sync_tabs_overflow();
            }));
        }
        tab_listeners.set_value(listeners);
    });
    on_cleanup(move || {
        tab_listeners.set_value(Vec::new());
        tab_settle.set_value(None);
        tab_observer.update_value(|existing| {
            if let Some((observer, _)) = existing.take() {
                observer.disconnect();
            }
        });
    });
    view! {
        <section class="af-page af-streaming" data-ui="v2">
            <header class="af-page-intro af-page-intro-plain af-st-intro">
                <div class="min-w-0">
                    <h2 class="af-page-title">
                        {move || tt(context, "Tabs.streamingHeading")}
                    </h2>
                    <p class="af-page-lede">
                        {move || tt(context, "Live playback, history and trends across your media servers.")}
                    </p>
                </div>
                <div class="af-st-intro-actions">
                    {move || {
                        if active.get() != "live" || dashboard.data.with(Value::is_null) {
                            return None;
                        }
                        let raw =
                            decoded_dashboard.with(|d| resolved_updated_at(d).map(str::to_owned))?;
                        let updated = fmt_time_smart(context, &raw);
                        Some(view! {
                            <span class="af-st-live-note">
                                <span class="af-v2-dot" aria-hidden="true"></span>
                                <span>
                                    {tt_with(
                                        context,
                                        "Live · updated {updated}",
                                        &[("updated", &updated)],
                                    )}
                                </span>
                            </span>
                        })
                    }}
                    <button
                        type="button"
                        class="af-v2-btn"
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
                        <Icon name=IconName::RefreshCw />
                        <span>{move || tt(context, "Common.refresh")}</span>
                    </button>
                </div>
            </header>
            <div
                class="af-tabs-scroll"
                node_ref=tabs_wrap
                data-overflow=move || if tabs_overflow.get() { "true" } else { "false" }
            >
                <TabsBar id_prefix="streaming" active tabs=streaming_tabs />
            </div>
            <Show when=move || !can_read_services.get()>
                <div role="status" class="af-v2-callout" data-tone="warn">
                    <div class="af-v2-callout-title">
                        <Icon name=IconName::CircleAlert />
                        <span>
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Services, false)
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                </div>
            </Show>
            {move || {
                dashboard
                    .error
                    .get()
                    .map(|e| {
                        view! {
                            <div role="alert" class="af-v2-callout" data-tone="bad">
                                <div class="af-v2-callout-title">
                                    <Icon name=IconName::CircleAlert />
                                    <span>
                                        {move || tt_with(context, "Live telemetry: {error}", &[("error", &(e.message).to_string())])}
                                    </span>
                                </div>
                            </div>
                        }
                    })
            }}
            <Show when=move || {
                active.with(|tab| tab == "live")
                    && dashboard.loading.get()
                    && dashboard.data.with(Value::is_null)
                    && dashboard.error.with(Option::is_none)
            }>
                <div class="af-st-skeleton-stack" aria-hidden="true">
                    <div class="af-st-skeleton-kpis">
                        <SkeletonBox class="af-st-skeleton-kpi" />
                        <SkeletonBox class="af-st-skeleton-kpi" />
                        <SkeletonBox class="af-st-skeleton-kpi" />
                        <SkeletonBox class="af-st-skeleton-kpi" />
                    </div>
                    <SkeletonBox class="af-st-skeleton-card" />
                </div>
            </Show>
            <TabPanel id_prefix="streaming" id=active>
                <Show when=move || active.get() == "live">
                    <div class="af-st-pane">
                    <ActiveSessions
                        dashboard
                        decoded=decoded_dashboard
                        servers
                        on_inspect=inspect
                        on_configure=configure_server
                    />
                    <div class="af-st-live-pair">
                        <LibraryOverview servers />
                        <ScheduledTasksSection decoded=decoded_dashboard on_changed=changed />
                    </div>
                    <ProviderConnections servers config config_open />
                    <DemoTelemetryBanner dashboard decoded=decoded_dashboard servers on_changed=changed />
                    <DashboardDistributions decoded=decoded_dashboard>
                        <div
                            class="af-st-filters"
                            role="group"
                            aria-label=move || tt(context, "Telemetry filters")
                        >
                            <label class="af-v2-select--inline">
                                <span
                                    id="streaming-trends-window-label"
                                    class="af-v2-select-label"
                                >
                                    {move || tt(context, "Window")}
                                </span>
                                <select
                                    class="af-v2-select"
                                    aria-labelledby="streaming-trends-window-label"
                                    aria-describedby="streaming-trends-window-desc"
                                    prop:value=move || window.get()
                                    on:change=move |e| window.set(event_target_value(&e))
                                >
                                    <option value="7">{move || tt(context, "7 days")}</option>
                                    <option value="30">{move || tt(context, "30 days")}</option>
                                    <option value="90">{move || tt(context, "90 days")}</option>
                                    <option value="all">{move || tt(context, "All time")}</option>
                                </select>
                            </label>
                            <span id="streaming-trends-window-desc" class="sr-only">
                                {move || tt(context, "Estimate window ").trim().to_string()}
                            </span>
                            <label class="af-v2-select--inline">
                                <span
                                    id="streaming-trends-method-label"
                                    class="af-v2-select-label"
                                >
                                    {move || tt(context, "Method")}
                                </span>
                                <select
                                    class="af-v2-select"
                                    aria-labelledby="streaming-trends-method-label"
                                    aria-describedby="streaming-trends-method-desc"
                                    prop:value=move || play_method.get()
                                    on:change=move |e| play_method.set(event_target_value(&e))
                                >
                                    <option value="all">{move || tt(context, "All (method and media filters)")}</option>
                                    <option value="DirectPlay">{move || tt(context, "Direct Play")}</option>
                                    <option value="DirectStream">{move || tt(context, "Direct Stream")}</option>
                                    <option value="Transcode">{move || tt(context, "Transcode")}</option>
                                    <option value="Unknown">{move || tt(context, "Unknown")}</option>
                                </select>
                            </label>
                            <span id="streaming-trends-method-desc" class="sr-only">
                                {move || tt(context, "Play method")}
                            </span>
                            <label class="af-v2-select--inline">
                                <span
                                    id="streaming-trends-media-label"
                                    class="af-v2-select-label"
                                >
                                    {move || tt(context, "Media")}
                                </span>
                                <select
                                    class="af-v2-select"
                                    aria-labelledby="streaming-trends-media-label"
                                    aria-describedby="streaming-trends-media-desc"
                                    prop:value=move || media_type.get()
                                    on:change=move |e| media_type.set(event_target_value(&e))
                                >
                                    <option value="all">{move || tt(context, "All (method and media filters)")}</option>
                                    <option value="Movie">{move || tt(context, "Movies")}</option>
                                    <option value="Episode">{move || tt(context, "Episodes")}</option>
                                    <option value="Audio">{move || tt(context, "Audio")}</option>
                                </select>
                            </label>
                            <span id="streaming-trends-media-desc" class="sr-only">
                                {move || tt(context, "Media type")}
                            </span>
                        </div>
                    </DashboardDistributions>
                    </div>
                </Show>
                <Show when=move || active.get() == "history">
                    <div class="af-st-pane">
                    <CanonicalHistory on_inspect=inspect />
                    <ImportedEstimates decoded=decoded_dashboard window />
                    </div>
                </Show>
                <Show when=move || active.get() == "administration" && context.is_admin()>
                    <HistoryAdministration servers on_changed=changed />
                </Show>
            </TabPanel>
            <StreamingDetails
                open=detail_open
                session=detail
                raw_dashboard=dashboard.data
                decoded=decoded_dashboard
                servers
                on_changed=Callback::new(move |()| dashboard.refresh())
            />
            <Show when=move || context.is_admin()>
                <StreamingServerSettings open=config_open server=config on_changed=changed />
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::{has_trailing_overflow, project_servers, resolved_updated_at};
    use crate::tabs::streaming::types::{Dashboard, ProviderStatus};
    use serde_json::json;

    #[test]
    fn project_servers_stays_equal_across_last_connected_at_poll_ticks() {
        let tick1: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Atlas Jellyfin",
            "status": "connected",
            "serverId": "jf-1",
            "lastConnectedAt": "2026-12-03T18:00:00Z"
        }))
        .unwrap();
        let tick2: ProviderStatus = serde_json::from_value(json!({
            "provider": "jellyfin",
            "name": "Atlas Jellyfin",
            "status": "connected",
            "serverId": "jf-1",
            "lastConnectedAt": "2026-12-03T18:00:15Z"
        }))
        .unwrap();
        assert_eq!(project_servers(&[tick1]), project_servers(&[tick2]));
    }

    #[test]
    fn tab_strip_trailing_overflow_tracks_scroll_position() {
        assert!(!has_trailing_overflow(0, 0, 0));
        assert!(!has_trailing_overflow(400, 400, 0));
        assert!(!has_trailing_overflow(401, 400, 0));
        assert!(has_trailing_overflow(520, 400, 0));
        assert!(has_trailing_overflow(520, 400, 60));
        assert!(!has_trailing_overflow(520, 400, 119));
        assert!(!has_trailing_overflow(520, 400, 120));
    }

    #[test]
    fn resolved_updated_at_prefers_live_summary_and_falls_back_to_dashboard() {
        let mut dashboard = Dashboard::default();
        assert_eq!(resolved_updated_at(&dashboard), None);

        dashboard.updated_at = "2026-12-03T02:39:00Z".into();
        assert_eq!(
            resolved_updated_at(&dashboard),
            Some("2026-12-03T02:39:00Z")
        );

        dashboard.live_summary.updated_at = "  ".into();
        assert_eq!(
            resolved_updated_at(&dashboard),
            Some("2026-12-03T02:39:00Z")
        );

        dashboard.live_summary.updated_at = "2026-12-03T02:40:00Z".into();
        assert_eq!(
            resolved_updated_at(&dashboard),
            Some("2026-12-03T02:40:00Z")
        );
    }
}
