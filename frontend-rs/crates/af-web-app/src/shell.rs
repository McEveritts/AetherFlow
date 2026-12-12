use crate::state::{
    app, clamp_tab_for_role, current_path, json_rows, navigate, query_param, stroke_icon,
    ActivePeerHealth, AppContext, PeerArea, TabId,
};
use af_web_core::{
    api::ApiClient,
    worker::{SearchItem, SearchMatch, WorkerRequest, WorkerResponse},
    worker_pool::WorkerPool,
    ws::{BrowserConnection, ConnectionState, TransportEvent},
};
use af_web_ui::{Badge, ConnectionStatus, Drawer, Modal, OverviewSkeleton};
use futures::future::{AbortHandle, Abortable};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::spawn_local;

fn shell_icon(name: &str) -> AnyView {
    stroke_icon(match name {
        "logout" => "M9 3H4v18h5 M9 12h12 M17 8l4 4-4 4",
        "menu" => "M3 6h18 M3 12h18 M3 18h18",
        "search" => "M10.5 3a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15Z m5.5 13 5 5",
        "transfers" => "M7 20V4 M3 8l4-4 4 4 M17 4v16 M13 16l4 4 4-4",
        "sun" => "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8Z M12 2v2 M12 20v2 M2 12h2 M20 12h2 M5 5l1.5 1.5 M17.5 17.5 19 19 M5 19l1.5-1.5 M17.5 6.5 19 5",
        "moon" => "M20.9 13a9 9 0 0 1-9.9-9.9A9 9 0 1 0 20.9 13Z",
        "bell" => "M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9 M10 21h4",
        _ => "M6 6l12 12 M6 18 18 6",
    })
}

#[component]
pub fn PublicRouteToolbar() -> impl IntoView {
    let context = app();
    view! {
        <div class="af-public-toolbar">
            <select
                class="af-locale-select af-input"
                aria-label=move || context.t("Shell.locale")
                prop:value=move || context.locale.get()
                on:change=move |event| context.set_locale(&event_target_value(&event))
            >
                {[("en", "English"), ("de", "Deutsch"), ("dk", "Dansk"), ("es", "Español"), ("fr", "Français"), ("zh", "中文")]
                    .into_iter().map(|(value, label)| view! { <option value=value>{label}</option> }).collect_view()}
            </select>
            <button
                type="button"
                class="af-btn af-theme-toggle af-public-theme-toggle"
                aria-label=move || context.t("Shell.toggleTheme")
                aria-pressed=move || context.is_light().to_string()
                on:click=move |_| context.toggle_theme()
            >
                {move || shell_icon(if context.is_light() { "moon" } else { "sun" })}
            </button>
        </div>
    }
}

#[component]
pub fn AuthGuard(children: ChildrenFn) -> impl IntoView {
    let context = app();
    Effect::new(move |_| {
        if !context.auth_loading.get() && context.user.with(Option::is_none) {
            navigate(&format!(
                "/login?returnTo={}",
                js_sys::encode_uri_component(&current_path())
            ));
        }
    });
    view! {
        <Show
            when=move || !context.auth_loading.get() && context.user.with(Option::is_some)
            fallback=|| view! { <div class="p-8"><OverviewSkeleton/></div> }
        >
            {children()}
        </Show>
    }
}

#[derive(Clone, Copy)]
struct ShellRefreshState {
    request: RwSignal<u64>,
    metrics: RwSignal<u64>,
    in_flight: StoredValue<Option<(u64, AbortHandle)>, LocalStorage>,
}

impl ShellRefreshState {
    fn finish(self, request: u64) {
        let _ = self.in_flight.try_update_value(|active| {
            if active.as_ref().is_some_and(|(id, _)| *id == request) {
                *active = None;
            }
        });
    }
}

/// Decides which telemetry `Connected` must refetch history. Views fetch history when they
/// mount, so a page's first connection has no gap to refill. A connection that follows an
/// earlier one, or a reconnecting, polling-fallback or offline period, does.
#[derive(Clone, Copy, Default)]
struct HistoryGapTracker {
    last: Option<ConnectionState>,
    gap: bool,
}

impl HistoryGapTracker {
    fn needs_history(&mut self, state: ConnectionState) -> bool {
        if self.last.replace(state) == Some(state) {
            return false;
        }
        match state {
            ConnectionState::Connecting => false,
            ConnectionState::Connected => std::mem::replace(&mut self.gap, true),
            ConnectionState::Reconnecting
            | ConnectionState::Fallback
            | ConnectionState::Offline => {
                self.gap = true;
                false
            }
        }
    }
}

fn abort_shell_refresh(revisions: ShellRefreshState) {
    let _ = revisions.in_flight.try_update_value(|active| {
        if let Some((_, abort)) = active.take() {
            abort.abort();
        }
    });
}

fn refresh_shell(context: AppContext, revisions: ShellRefreshState) {
    // A slow cohort is allowed to finish. Poll ticks while it is active are
    // coalesced; a later tick starts the next cohort after the guard drops.
    let Some(Some((request, registration))) = revisions.in_flight.try_update_value(|active| {
        if active.is_some() {
            return None;
        }
        revisions.request.update(|n| *n = n.wrapping_add(1));
        let request = revisions.request.get_untracked();
        let (abort, registration) = AbortHandle::new_pair();
        *active = Some((request, abort));
        Some((request, registration))
    }) else {
        return;
    };
    let epoch = context.session_epoch.get_untracked();
    let server_epoch = context.server_epoch.get_untracked();
    let services_grant_epoch = context.area_revocation_epoch_untracked(PeerArea::Services);
    let metrics_revision = revisions.metrics.get_untracked();
    let services_request = context.begin_services_request();
    let can_read_services = context.can_read_area_untracked(PeerArea::Services);
    spawn_local(async move {
        let work = async move {
            let (metrics, services, notifications) = futures::join!(
                ApiClient.get("/api/v1/auth/system/metrics"),
                async {
                    if can_read_services {
                        Some(ApiClient.get("/api/v1/auth/services").await)
                    } else {
                        None
                    }
                },
                ApiClient.get("/api/v1/auth/notifications")
            );
            if context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.user.try_get_untracked().flatten().is_none()
                || revisions.request.try_get_untracked() != Some(request)
            {
                return;
            }
            if let Some(metrics) = metrics
                .ok()
                .filter(|_| revisions.metrics.try_get_untracked() == Some(metrics_revision))
            {
                context.publish_metrics(metrics);
            }
            if let Some(Ok(services)) = services {
                context.finish_services_request(services_request, services);
            }
            if let Ok(notifications) = notifications {
                context.notifications.set(json_rows(&notifications));
            }
            if context.is_admin_untracked()
                && can_read_services
                && context.can_read_area_untracked(PeerArea::Services)
                && context.area_revocation_epoch_untracked(PeerArea::Services)
                    == services_grant_epoch
            {
                if let Ok(pending) = ApiClient
                    .get("/api/v1/admin/actions/pending?status=pending&limit=1")
                    .await
                {
                    if context.session_epoch.try_get_untracked() != Some(epoch)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || revisions.request.try_get_untracked() != Some(request)
                        || !context.can_read_area_untracked(PeerArea::Services)
                        || context.area_revocation_epoch_untracked(PeerArea::Services)
                            != services_grant_epoch
                    {
                        return;
                    }
                    context.pending.set(
                        pending["total"]
                            .as_u64()
                            .or_else(|| pending["count"].as_u64())
                            .map(|n| n as usize)
                            .unwrap_or_else(|| json_rows(&pending).len()),
                    );
                }
            }
        };
        let _ = Abortable::new(work, registration).await;
        // Abortable has dropped the cohort's request guards before another
        // timer tick can observe an empty slot and start the next cohort.
        revisions.finish(request);
    });
}
#[component]
pub fn Dashboard() -> impl IntoView {
    let context = app();
    view! {
        <For each=move || [context.session_epoch.get()] key=|epoch| *epoch let:_>
            <AuthenticatedShell/>
        </For>
    }
}

#[component]
fn AuthenticatedShell() -> impl IntoView {
    let context = app();
    let epoch = context.session_epoch.get_untracked();
    let revisions = ShellRefreshState {
        request: RwSignal::new(0),
        metrics: RwSignal::new(0),
        in_flight: StoredValue::new_local(None),
    };
    on_cleanup(move || abort_shell_refresh(revisions));
    let initial_tab_explicit = query_param("tab").is_some();
    Effect::new(move |_| {
        let loading = context.auth_loading.get();
        let authenticated = context.user.with(Option::is_some);
        let tab = context.tab.get();
        if !loading && authenticated && clamp_tab_for_role(tab, context.is_admin()) != tab {
            context.tab.set(TabId::Overview);
            context.replace_tab_url(TabId::Overview);
        }
    });
    let history = StoredValue::new_local(web_sys::window().map(|window| {
        EventListener::new(&window, "popstate", move |_| {
            let target = query_param("tab")
                .map(|key| TabId::from_key(&key))
                .unwrap_or_default();
            context.tab.set(context.resolve_tab(target));
            context.mobile_open.set(false);
        })
    }));
    on_cleanup(move || history.set_value(None));
    if context.is_admin() {
        context.refresh_peers_snapshot();
    }
    let peer_polling = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        15_000,
        move || {
            if context.is_admin() {
                context.refresh_peers_snapshot();
            }
        },
    )));
    on_cleanup(move || peer_polling.set_value(None));
    let initial_server_epoch = context.server_epoch.get_untracked();
    let settings_abort = StoredValue::new_local(None::<AbortHandle>);
    let connection = StoredValue::new_local(None::<BrowserConnection>);
    on_cleanup(move || {
        settings_abort.update_value(|active| {
            if let Some(abort) = active.take() {
                abort.abort();
            }
        });
        connection.set_value(None);
    });
    Effect::new(move |_| {
        let server_epoch = context.server_epoch.get();
        abort_shell_refresh(revisions);
        connection.set_value(None);
        refresh_shell(context, revisions);
        let history_gap = std::cell::Cell::new(HistoryGapTracker::default());
        connection.set_value(Some(BrowserConnection::start_with_services_gate(
            move || context.can_read_area_untracked(PeerArea::Services),
            move |event| {
                if context.session_epoch.try_get_untracked() != Some(epoch)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.user.try_get_untracked().flatten().is_none()
                {
                    return;
                }
                match event {
                    TransportEvent::State(state) => {
                        context.connection.set(state);
                        let mut tracker = history_gap.get();
                        let refetch = tracker.needs_history(state);
                        history_gap.set(tracker);
                        if refetch {
                            context.history_revision.update(|v| *v += 1);
                        }
                    }
                    TransportEvent::Metrics(metrics) => {
                        revisions.metrics.update(|n| *n = n.wrapping_add(1));
                        context.publish_metrics(metrics);
                    }
                    TransportEvent::Services(services) => {
                        context.publish_live_services(services);
                    }
                    TransportEvent::Control(event) => match event["type"].as_str() {
                        Some("MARKETPLACE_UPDATE" | "package:progress" | "SYSTEM_HEAL") => {
                            context.marketplace_revision.update(|v| *v += 1)
                        }
                        Some("ACTION_QUEUED") => {
                            if context.can_read_area_untracked(PeerArea::Services) {
                                context.pending.update(|v| *v += 1);
                            }
                        }
                        Some(
                            "MAINTENANCE" | "MAINTENANCE_MODE" | "SERVER_RESTART"
                            | "SYSTEM_RESTART",
                        ) => context.banners.update(|b| {
                            b.push(
                                event["data"]["message"]
                                    .as_str()
                                    .or_else(|| event["message"].as_str())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| context.t("Shell.maintenance")),
                            )
                        }),
                        _ => {}
                    },
                }
            },
        )));
    });
    Effect::new(move |_| {
        let server_epoch = context.server_epoch.get();
        let can_read_settings = context.can_read_area(PeerArea::Settings);
        let is_remote = context.is_remote_untracked();
        settings_abort.update_value(|active| {
            if let Some(abort) = active.take() {
                abort.abort();
            }
        });
        if !can_read_settings {
            return;
        }
        let settings_request = context.begin_settings_request();
        let (abort, settings_registration) = AbortHandle::new_pair();
        settings_abort.set_value(Some(abort));
        spawn_local(async move {
            let work = async move {
                let result = ApiClient.get("/api/v1/auth/settings").await;
                if context.session_epoch.try_get_untracked() != Some(epoch)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                {
                    return;
                }
                match result {
                    Ok(settings) => {
                        if !context.finish_settings_request(settings_request, settings.clone()) {
                            return;
                        }
                        if !is_remote
                            && server_epoch == initial_server_epoch
                            && !initial_tab_explicit
                            && context.tab.get_untracked() == TabId::Overview
                        {
                            if let Some(default_tab) = settings["defaultDashboard"]
                                .as_str()
                                .filter(|tab| !tab.is_empty())
                            {
                                let target = TabId::from_key(default_tab);
                                if clamp_tab_for_role(target, context.is_admin_untracked())
                                    == target
                                {
                                    context.tab.set(context.resolve_tab(target));
                                    if target != TabId::Overview {
                                        context.replace_tab_url(target);
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if !matches!(
                            error.code.as_deref(),
                            Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                        ) && context.can_read_area_untracked(PeerArea::Settings)
                        {
                            context.toast(context.t(&error.message), true);
                        }
                    }
                }
            };
            let _ = Abortable::new(work, settings_registration).await;
        });
    });
    let prev_services_access = StoredValue::new((
        context.server_epoch.get_untracked(),
        context.can_read_area_untracked(PeerArea::Services),
    ));
    Effect::new(move |_| {
        let server_epoch = context.server_epoch.get();
        let can_read_services = context.can_read_area(PeerArea::Services);
        let (prev_epoch, prev_allowed) = prev_services_access.get_value();
        prev_services_access.set_value((server_epoch, can_read_services));
        if prev_epoch != server_epoch {
            return;
        }
        if prev_allowed && !can_read_services {
            abort_shell_refresh(revisions);
        } else if !prev_allowed && can_read_services {
            abort_shell_refresh(revisions);
            refresh_shell(context, revisions);
        }
    });
    let polling = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        30_000,
        move || refresh_shell(context, revisions),
    )));
    on_cleanup(move || polling.set_value(None));
    let main = NodeRef::<leptos::html::Main>::new();
    Effect::new(move |_| {
        context.tab.track();
        if let Some(main) = main.get() {
            main.set_scroll_top(0);
        }
    });
    view! {
        <div class="af-shell flex min-h-screen min-w-0 max-w-full">
            <Sidebar/>
            <main
                id="main-content" node_ref=main tabindex="-1"
                data-dashboard-main="true" data-scroller="main"
                class="flex-1 min-w-0 max-w-full relative z-10 overflow-y-auto focus:outline-none"
            >
                <Header/>
                <ActiveServerBar/>
                <GlobalBanners/>
                <div id="dashboard-content" tabindex="-1" class="af-tab-content min-w-0 max-w-full pb-8">
                    <crate::tabs::TabRouter/>
                </div>
            </main>
            <MobileNavigation/>
            <OnboardingWizard/>
            <GlobalCommandPalette/>
            <NotificationDrawer/>
        </div>
    }
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let context = app();
    let pinned = context.sidebar_pinned;
    Effect::new(move |_| {
        context.tab.track();
        pinned.track();
        if let Some(window) = web_sys::window() {
            let callback = Closure::once_into_js(move || {
                if let Some(active) = web_sys::window().and_then(|w| w.document()).and_then(|d| {
                    d.query_selector("#desktop-sidebar-navigation .af-nav-active")
                        .ok()
                        .flatten()
                }) {
                    // Scrolling the active button into view also moves the browser's
                    // starting point for Tab. Scroll only the navigation container.
                    if let Some(nav) = active.parent_element() {
                        let bounds = nav.get_bounding_client_rect();
                        let item = active.get_bounding_client_rect();
                        let delta = if item.top() < bounds.top() {
                            item.top() - bounds.top()
                        } else {
                            (item.bottom() - bounds.bottom()).max(0.0)
                        };
                        if delta != 0.0 {
                            nav.set_scroll_top(nav.scroll_top() + delta.round() as i32);
                        }
                    }
                }
            });
            let _ = window.request_animation_frame(callback.unchecked_ref());
        }
    });
    view! {
        <aside
            id="desktop-sidebar-navigation"
            class="af-sidebar obs-gpu-120hz-rail shrink-0 relative z-30"
            class:af-sidebar-expanded=move || pinned.get()
        >
            <button
                type="button" class="af-logo-button"
                aria-label=move || format!("AetherFlow: {}", context.t(if pinned.get() { "Shell.collapseSidebar" } else { "Shell.expandSidebar" }))
                aria-expanded=move || pinned.get().to_string()
                on:click=move |_| {
                    context.haptic(8);
                    context.set_sidebar_pinned(!pinned.get_untracked());
                }
            >
                <span class="obs-brand-logo af-sidebar-logo">
                    <img src="/img/aetherflow-mark.svg" alt="" class="obs-brand-mark"/>
                </span>
                <span class="af-nav-label font-semibold text-lg">"AetherFlow"</span>
            </button>
            <nav
                aria-label=move || context.t("Shell.mainNavigation")
                class="flex flex-col gap-1 flex-1 min-h-0 overflow-y-auto py-3"
            >
                {move || TabId::listed(context.is_admin()).map(|tab| view! {
                    <button
                        type="button"
                        class=format!("af-nav-button af-nav-{}", tab.key())
                        class:af-nav-active=move || context.tab.get() == tab
                        aria-label=move || tab.localized_label(&context.locale.get())
                        data-testid=format!("nav-{}", tab.key())
                        title=move || tab.localized_label(&context.locale.get())
                        aria-current=move || if context.tab.get() == tab { Some("page") } else { None }
                        on:click=move |_| context.select_tab(tab)
                    >
                        <span class="af-nav-icon" aria-hidden="true">{tab.icon_svg()}</span>
                        <span class="af-nav-label">{move || tab.localized_label(&context.locale.get())}</span>
                        {(tab == TabId::Inbox).then(|| view! {
                            <Show when=move || { context.pending.get() > 0 }>
                                <span
                                    class="af-pending-badge"
                                    aria-label=move || context.t_with("Shell.pendingActions", &[("count", &context.pending.get().to_string())])
                                >
                                    {move || context.pending.get()}
                                </span>
                            </Show>
                        })}
                    </button>
                }).collect_view()}
            </nav>
            <button
                type="button" class="af-nav-button my-3"
                aria-label=move || context.t("Shell.logout")
                data-testid="nav-logout"
                title=move || context.t("Shell.logout")
                on:click=move |_| context.logout()
            >
                <span class="af-nav-icon" aria-hidden="true">{shell_icon("logout")}</span>
                <span class="af-nav-label">{move || context.t("Shell.logout")}</span>
            </button>
        </aside>
    }
}

#[component]
fn MobileNavigation() -> impl IntoView {
    const DOCK_TABS: [TabId; 3] = [TabId::Overview, TabId::Services, TabId::Streaming];
    let context = app();
    view! {
        <nav class="af-mobile-dock" aria-label=move || context.t("Shell.mobileDock")>
            {DOCK_TABS.into_iter().map(|tab| view! {
                <button
                    class="af-dock-button"
                    aria-label=move || tab.localized_label(&context.locale.get())
                    title=move || context.t_with("Shell.openTab", &[("tab", &tab.localized_label(&context.locale.get()))])
                    aria-current=move || if context.tab.get() == tab { Some("page") } else { None }
                    on:click=move |_| {
                        context.haptic(8);
                        context.select_tab(tab);
                    }
                >
                    <span aria-hidden="true">{tab.icon_svg()}</span>
                    <span>{move || tab.localized_label(&context.locale.get())}</span>
                </button>
            }).collect_view()}
            <button
                class="af-dock-button"
                aria-label=move || context.t("Shell.more")
                title=move || context.t("Shell.openNavigationMenu")
                aria-current=move || (!DOCK_TABS.contains(&context.tab.get())).then_some("true")
                aria-expanded=move || context.mobile_open.get().to_string()
                on:click=move |_| {
                    context.haptic(8);
                    context.mobile_open.set(true);
                }
            >
                <span aria-hidden="true">{shell_icon("menu")}</span>
                <span>{move || context.t("Shell.more")}</span>
            </button>
        </nav>
        <Drawer open=context.mobile_open title=Signal::derive(move || context.t("Shell.navigation"))>
            <nav aria-label=move || context.t("Shell.mobileNavigation") class="af-mobile-nav flex flex-col">
                {move || TabId::listed(context.is_admin()).map(|tab| view! {
                    <button
                        type="button"
                        class=format!("af-mobile-nav-button af-nav-button af-nav-{}", tab.key())
                        class:af-nav-active=move || context.tab.get() == tab
                        aria-label=move || tab.localized_label(&context.locale.get())
                        aria-current=move || if context.tab.get() == tab { Some("page") } else { None }
                        data-testid=format!("mobile-nav-{}", tab.key())
                        on:click=move |_| {
                            context.haptic(8);
                            context.select_tab(tab);
                        }
                    >
                        <span class="af-nav-icon" aria-hidden="true">{tab.icon_svg()}</span>
                        <span>{move || tab.localized_label(&context.locale.get())}</span>
                        {(tab == TabId::Inbox).then(|| view! {
                            <Show when=move || { context.pending.get() > 0 }>
                                <span class="af-pending-badge" aria-hidden="true">
                                    {move || context.pending.get()}
                                </span>
                            </Show>
                        })}
                    </button>
                }).collect_view()}
                <button
                    type="button"
                    class="af-mobile-nav-button af-nav-button"
                    aria-label=move || context.t("Shell.logout")
                    data-testid="mobile-nav-logout"
                    on:click=move |_| context.logout()
                >
                    <span class="af-nav-icon" aria-hidden="true">{shell_icon("logout")}</span>
                    <span>{move || context.t("Shell.logout")}</span>
                </button>
            </nav>
        </Drawer>
    }
}

fn safe_avatar_src(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    if trimmed.starts_with('/') {
        if !trimmed.starts_with("//") && !trimmed.starts_with("/\\") && !trimmed.contains("..") {
            return Some(trimmed.to_string());
        }
        return None;
    }
    if [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/jpg;base64,",
        "data:image/webp;base64,",
        "data:image/gif;base64,",
        "data:image/avif;base64,",
    ]
    .iter()
    .any(|prefix| {
        trimmed
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && trimmed.len() > prefix.len()
            && trimmed[prefix.len()..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    }) {
        return Some(trimmed.to_string());
    }
    if trimmed
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("blob:"))
        && trimmed.len() > 5
        && !trimmed.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Some(trimmed.to_string());
    }
    if url::Url::parse(trimmed).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    }) {
        return Some(trimmed.to_string());
    }
    None
}

fn account_avatar_src(raw: &str) -> Option<String> {
    // The signed-in operator avatar belongs to the local managing server, never a remote peer.
    safe_avatar_src(raw)
}

fn palette_items(context: AppContext, locale: &str) -> Vec<SearchItem> {
    let is_admin = context.is_admin();
    let mut items: Vec<SearchItem> = TabId::ALL
        .into_iter()
        .filter(|t| !t.is_admin_only() || is_admin)
        .map(|tab| SearchItem {
            id: tab.key().into(),
            text: tab.localized_label(locale),
        })
        .collect();
    let t = |key: &str| af_web_core::i18n::translate(locale, key);
    items.push(SearchItem {
        id: "action:toggle-theme".into(),
        text: t("Shell.toggleTheme"),
    });
    items.push(SearchItem {
        id: "action:notifications".into(),
        text: t("Shell.notifications"),
    });
    items.push(SearchItem {
        id: "action:settings-profile".into(),
        text: t("Account & Profile Security"),
    });
    items.push(SearchItem {
        id: "action:settings-display".into(),
        text: t("Configure Display & Preferences"),
    });
    items.push(SearchItem {
        id: "action:services-attention".into(),
        text: t("Triage Services Needing Attention"),
    });
    if is_admin {
        items.push(SearchItem {
            id: "action:mcbrowser-policy".into(),
            text: t("Settings.mcbrowserPolicy"),
        });
        if context.is_remote_untracked() {
            items.push(SearchItem {
                id: "action:exit-server".into(),
                text: t("PeerSwitch.commandExitServer"),
            });
        }
        let current_peer = context.active_server_id.get_untracked();
        for peer in context.eligible_peers() {
            if current_peer.as_deref() != Some(peer.id.as_str()) {
                items.push(SearchItem {
                    id: format!("action:switch-peer:{}", peer.id),
                    text: af_web_core::i18n::translate_with(
                        locale,
                        "PeerSwitch.commandManagePeer",
                        &[("server", &peer.name)],
                    ),
                });
            }
        }
    }
    items.push(SearchItem {
        id: "action:logout".into(),
        text: t("Shell.logout"),
    });
    items
}

fn dispatch_palette_selection(context: AppContext, id: &str) {
    if let Some(peer_id) = id.strip_prefix("action:switch-peer:") {
        if context.is_admin() {
            let _ = context.select_server(Some(peer_id.to_string()));
        }
        return;
    }
    match id {
        "action:toggle-theme" => context.toggle_theme(),
        "action:notifications" => context.notifications_open.set(true),
        "action:settings-profile" => context.navigate_to_subtab(TabId::Settings, "profile"),
        "action:settings-display" => context.navigate_to_subtab(TabId::Settings, "appearance"),
        "action:services-attention" => context.navigate_to_subtab(TabId::Services, "attention"),
        "action:mcbrowser-policy" if context.is_admin() => {
            context.navigate_to_subtab(TabId::McBrowser, "policy");
        }
        "action:exit-server" => context.exit_to_local_server(),
        "action:logout" => context.logout(),
        _ => context.select_tab(TabId::from_key(id)),
    }
}

#[component]
pub fn ActiveServerBar() -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || context.is_remote()>
            {move || {
                let server_id = context.active_server_id.get().unwrap_or_default();
                let server_name = context
                    .active_server_name()
                    .unwrap_or_else(|| server_id.clone());
                let accent = context.active_server_accent();
                let health = context
                    .active_peer_health()
                    .unwrap_or(ActivePeerHealth::Revoked);
                let degraded = !health.allows_management();
                let bar_style = if degraded {
                    "border-rose-500 text-rose-200".to_string()
                } else {
                    accent
                        .map(|a| format!("{} {}", a.bar_class, a.text_class))
                        .unwrap_or_else(|| "border-cyan-400 text-cyan-200".into())
                };
                let dot_style = if degraded {
                    "w-2.5 h-2.5 rounded-full shrink-0 bg-rose-500".to_string()
                } else {
                    accent
                        .map(|a| format!("w-2.5 h-2.5 rounded-full shrink-0 {}", a.dot_class))
                        .unwrap_or_else(|| "w-2.5 h-2.5 rounded-full shrink-0 bg-cyan-400".into())
                };
                let access_summary = context
                    .active_peer()
                    .and_then(|peer| peer.grants.outbound)
                    .map(|grant| {
                        crate::tabs::cluster::peers::summarize_access_map(
                            &context.locale.get(),
                            &grant.access,
                        )
                    })
                    .unwrap_or_default();
                let health_detail = match health {
                    ActivePeerHealth::Unreachable => Some(context.t_with(
                        "PeerSwitch.peerUnreachableReason",
                        &[("server", &server_name)],
                    )),
                    ActivePeerHealth::Revoked => Some(context.t_with(
                        "PeerSwitch.peerRevokedReason",
                        &[("server", &server_name)],
                    )),
                    ActivePeerHealth::Incompatible => Some(context.t_with(
                        "PeerSwitch.peerIncompatibleReason",
                        &[("server", &server_name)],
                    )),
                    ActivePeerHealth::NoGrant => Some(context.t_with(
                        "PeerSwitch.noGrantReason",
                        &[("server", &server_name)],
                    )),
                    ActivePeerHealth::Limited => context.active_peer().and_then(|peer| {
                        if peer.missing_capabilities.is_empty() {
                            None
                        } else {
                            let caps = peer.missing_capabilities.join(", ");
                            Some(context.t_with(
                                "Cluster.compatLimitedHint",
                                &[("peer", &server_name), ("caps", &caps)],
                            ))
                        }
                    }),
                    ActivePeerHealth::Healthy => None,
                };
                let health_attr = match health {
                    ActivePeerHealth::Healthy => "healthy",
                    ActivePeerHealth::Limited => "limited",
                    ActivePeerHealth::Unreachable => "unreachable",
                    ActivePeerHealth::Incompatible => "incompatible",
                    ActivePeerHealth::Revoked => "revoked",
                    ActivePeerHealth::NoGrant => "no-grant",
                };
                view! {
                    <div
                        role="region"
                        aria-label=move || context.t("PeerSwitch.identityBarLabel")
                        data-testid="active-server-bar"
                        data-server-id=server_id
                        data-server-accent=accent.map(|a| a.key).unwrap_or("cyan")
                        data-server-health=health_attr
                        class=format!(
                            "af-server-bar px-4 md:px-8 py-2 flex flex-wrap items-center justify-between gap-3 {bar_style}"
                        )
                    >
                        <div class="flex flex-wrap items-center gap-3 min-w-0">
                            <span class=dot_style aria-hidden="true"></span>
                            <div class="min-w-0 space-y-0.5">
                                <div class="flex flex-wrap items-center gap-2">
                                    <span class="font-semibold text-sm">
                                        {context.t_with(
                                            "PeerSwitch.managingBanner",
                                            &[("server", &server_name)],
                                        )}
                                    </span>
                                    <Badge
                                        label=context.t(health.status_key())
                                        tone=health.badge_tone()
                                    />
                                </div>
                                {(!access_summary.is_empty() && health.allows_management()).then(|| {
                                    view! {
                                        <p class="text-xs text-slate-300 break-words">
                                            {access_summary}
                                        </p>
                                    }
                                })}
                                {health_detail.map(|detail| {
                                    view! {
                                        <p
                                            role=if degraded { "alert" } else { "status" }
                                            data-testid="active-server-health-detail"
                                            class=if degraded {
                                                "text-xs text-rose-200 font-medium"
                                            } else {
                                                "text-xs text-amber-200"
                                            }
                                        >
                                            {detail}
                                        </p>
                                    }
                                })}
                            </div>
                        </div>
                        <button
                            type="button"
                            class="af-btn font-medium shrink-0"
                            data-testid="exit-active-server"
                            on:click=move |_| context.exit_to_local_server()
                        >
                            {move || context.t("PeerSwitch.exitToThisServer")}
                        </button>
                    </div>
                }
            }}
        </Show>
    }
}

#[component]
pub fn Header() -> impl IntoView {
    let context = app();
    let unread = Memo::new(move |_| {
        context
            .notifications
            .with(|notes| notes.iter().filter(|note| note["read"] != true).count())
    });
    let account_item = RwSignal::new(None::<usize>);
    let account_trigger = NodeRef::<leptos::html::Button>::new();
    let account_items = [(); 3].map(|_| NodeRef::<leptos::html::Button>::new());
    let last_item = account_items.len() - 1;
    let close_account = move || {
        if let Some(button) = account_trigger.get_untracked() {
            let _ = button.focus();
        }
        account_item.set(None);
    };
    Effect::new(move |_| {
        if let Some(button) = account_item
            .get()
            .and_then(|index| account_items[index].get())
        {
            let _ = button.focus();
        }
    });
    let transfers_open = RwSignal::new(false);
    let transfers_trigger = NodeRef::<leptos::html::Button>::new();
    let avatar_failed = RwSignal::new(false);
    let apple_keyboard = web_sys::window()
        .and_then(|window| window.navigator().platform().ok())
        .is_some_and(|platform| {
            platform.starts_with("Mac") || matches!(platform.as_str(), "iPad" | "iPhone" | "iPod")
        });
    let shortcut = if apple_keyboard { "⌘ K" } else { "Ctrl+K" };
    let escape_listener = StoredValue::new_local(web_sys::window().map(|window| {
        EventListener::new(&window, "keydown", move |event| {
            if event
                .dyn_ref::<web_sys::KeyboardEvent>()
                .is_some_and(|key| key.key() == "Escape")
            {
                if account_item.get_untracked().is_some() {
                    close_account();
                }
                if transfers_open.try_get_untracked() == Some(true) {
                    transfers_open.set(false);
                    if let Some(button) = transfers_trigger.get_untracked() {
                        let _ = button.focus();
                    }
                }
            }
        })
    }));
    on_cleanup(move || escape_listener.set_value(None));
    Effect::new(move |_| {
        let _ = context.typed_user().map(|u| u.avatar_url);
        context.active_server_id.track();
        avatar_failed.set(false);
    });
    view! {
        <header class="af-header sticky top-0 z-20">
            <div class="af-header-heading">
                <button
                    class="af-hamburger af-btn"
                    aria-label=move || context.t("Shell.openNavigation")
                    on:click=move |_| context.mobile_open.set(true)
                >
                    {shell_icon("menu")}
                </button>
                <div class="min-w-0">
                    <h1 class="text-lg leading-6 font-semibold wrap-anywhere">{move || context.tab.get().localized_label(&context.locale.get())}</h1>
                    <ConnectionStatus state=context.connection locale=context.locale/>
                </div>
                // The server switcher sits at the end of the heading row: beside the
                // other controls on a wide screen, and beside the page title on a
                // phone, where the second row has no room for it.
                <Show when=move || {
                    context.is_admin()
                        && (!context.eligible_peers().is_empty() || context.is_remote())
                }>
                    <select
                        data-testid="server-switcher"
                        aria-label=move || context.t("PeerSwitch.switchServerLabel")
                        class="af-server-select af-input"
                        prop:value=move || context.active_server_id.get().unwrap_or_default()
                        on:change=move |event| {
                            let val = event_target_value(&event);
                            if val.is_empty() {
                                context.exit_to_local_server();
                            } else {
                                let _ = context.select_server(Some(val));
                            }
                        }
                    >
                        <option value="">{move || context.t("PeerSwitch.thisServer")}</option>
                        {move || {
                            let mut options = context.eligible_peers();
                            if let Some(active) = context.active_peer() {
                                if !options.iter().any(|p| p.id == active.id) {
                                    options.push(active);
                                }
                            }
                            options
                                .into_iter()
                                .map(|peer| {
                                    view! {
                                        <option value=peer.id.clone()>{peer.name}</option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                </Show>
            </div>
            <div class="af-header-actions">
                <button
                    class="af-command-button af-btn px-3 text-sm inline-flex items-center gap-2"
                    aria-label=move || context.t("Shell.openCommandPalette")
                    aria-keyshortcuts="Control+K Meta+K"
                    title=move || context.t_with("Shell.commandPaletteShortcut", &[("shortcut", shortcut)])
                    on:click=move |_| context.command_open.set(true)
                >
                    {shell_icon("search")}
                    <span class="af-command-label">{move || context.t("Shell.search")}</span>
                    <kbd class="text-xs text-slate-400">{shortcut}</kbd>
                </button>
                <button
                    class="af-btn af-theme-toggle px-3"
                    aria-label=move || context.t("Shell.toggleTheme")
                    aria-pressed=move || context.is_light().to_string()
                    on:click=move |_| context.toggle_theme()
                >
                    {move || shell_icon(if context.is_light() { "moon" } else { "sun" })}
                </button>
                <Show when=move || !context.transfers.with(Vec::is_empty)>
                    <div class="af-header-popover-anchor relative">
                        <button
                            type="button"
                            node_ref=transfers_trigger
                            class="af-transfer-button af-btn inline-flex items-center gap-1.5"
                            data-testid="header-transfers-trigger"
                            aria-haspopup="dialog"
                            aria-expanded=move || transfers_open.get().to_string()
                            aria-label=move || context.t("Background transfers")
                            on:click=move |_| {
                                account_item.set(None);
                                transfers_open.update(|open| *open = !*open);
                            }
                        >
                            <span class="af-header-control-label">{move || context.t("Transfers")}</span>
                            <span class="af-transfer-icon" aria-hidden="true">{shell_icon("transfers")}</span>
                            <span class="af-count">
                                {move || context.transfers.with(|rows| {
                                    let active = rows.iter().filter(|r| r.active).count();
                                    if active > 0 { active } else { rows.len() }
                                })}
                            </span>
                        </button>
                        <Show when=move || transfers_open.get()>
                            <div
                                role="dialog"
                                aria-label=move || context.t("Background transfers")
                                data-testid="header-transfers-popover"
                                class="af-popover absolute right-0 mt-2 w-80 max-w-[90vw] p-3 z-40 space-y-2"
                            >
                                <div class="flex items-center justify-between gap-2">
                                    <p class="af-caps">
                                        {move || context.t("Background transfers")}
                                    </p>
                                    <button
                                        type="button"
                                        class="af-btn af-flush-end"
                                        data-tone="accent"
                                        on:click=move |_| {
                                            transfers_open.set(false);
                                            context.select_tab(TabId::McBrowser);
                                        }
                                    >
                                        {move || context.t("Navigation.mcbrowser")}
                                    </button>
                                </div>
                                <ul class="space-y-2 max-h-60 overflow-auto">
                                    {move || context.transfers.get().into_iter().map(|row| {
                                        let pct = if row.size > 0 {
                                            ((row.sent as f64 / row.size as f64) * 100.0).clamp(0.0, 100.0)
                                        } else {
                                            0.0
                                        };
                                        view! {
                                            <li class="text-xs border-b border-white/5 pb-2 space-y-1">
                                                <div class="flex justify-between gap-2">
                                                    <span class="font-mono truncate">{row.path}</span>
                                                    <span class="text-slate-400 shrink-0">{move || context.t(&row.status)}</span>
                                                </div>
                                                <progress class="w-full h-1.5" max="100" value=pct />
                                            </li>
                                        }
                                    }).collect_view()}
                                </ul>
                            </div>
                        </Show>
                    </div>
                </Show>
                <button
                    class="af-btn relative"
                    aria-label=move || match unread.get() {
                        0 => context.t("Shell.notifications"),
                        count => context.t_with("Shell.notificationsUnread", &[("count", &count.to_string())]),
                    }
                    on:click=move |_| {
                        account_item.set(None);
                        transfers_open.set(false);
                        context.notifications_open.set(true);
                    }
                >
                    {shell_icon("bell")}
                    <Show when=move || { unread.get() > 0 }>
                        <span class="af-notification-dot" aria-hidden="true"></span>
                    </Show>
                </button>
                <div
                    class="af-header-popover-anchor relative"
                    on:focusout=move |event: web_sys::FocusEvent| {
                        let anchor = event.current_target().and_then(|el| el.dyn_into::<web_sys::Node>().ok());
                        let next = event.related_target().and_then(|el| el.dyn_into::<web_sys::Node>().ok());
                        if !anchor.is_some_and(|el| el.contains(next.as_ref())) {
                            account_item.set(None);
                        }
                    }
                >
                    <button
                        type="button"
                        node_ref=account_trigger
                        class="af-user-badge"
                        data-testid="header-account-menu-trigger"
                        aria-label=move || context.t("Account menu")
                        aria-haspopup="menu"
                        aria-controls=move || account_item.get().is_some().then_some("af-account-menu")
                        aria-expanded=move || account_item.get().is_some().to_string()
                        title=move || context.typed_user().map(|user| user.role).unwrap_or_else(|| "user".into())
                        on:click=move |_| {
                            transfers_open.set(false);
                            account_item.update(|item| *item = item.is_none().then_some(0));
                        }
                        on:keydown=move |event: web_sys::KeyboardEvent| {
                            let index = match event.key().as_str() {
                                "ArrowDown" => 0,
                                "ArrowUp" => last_item,
                                _ => return,
                            };
                            event.prevent_default();
                            transfers_open.set(false);
                            account_item.set(Some(index));
                        }
                    >
                        {move || {
                            let user = context.typed_user();
                            let avatar = user
                                .as_ref()
                                .filter(|_| !avatar_failed.get())
                                .and_then(|u| account_avatar_src(&u.avatar_url));
                            let initial = user
                                .as_ref()
                                .and_then(|u| u.username.chars().next())
                                .unwrap_or('A')
                                .to_ascii_uppercase()
                                .to_string();
                            if let Some(src) = avatar {
                                view! {
                                    <img
                                        src=src
                                        alt=""
                                        class="af-avatar w-5 h-5"
                                        on:error=move |_| avatar_failed.set(true)
                                    />
                                }
                                    .into_any()
                            } else {
                                view! {
                                    <span
                                        aria-hidden="true"
                                        data-initial=initial
                                        class="af-avatar af-avatar-initial w-5 h-5 text-xs"
                                    ></span>
                                }
                                    .into_any()
                            }
                        }}
                        <span class="af-header-control-label">{move || context.typed_user().map(|user| user.username).unwrap_or_else(|| context.t("Shell.operator"))}</span>
                    </button>
                    <Show when=move || account_item.get().is_some()>
                        <div
                            role="menu" id="af-account-menu"
                            aria-label=move || context.t("Account menu")
                            data-testid="header-account-menu"
                            class="af-popover absolute right-0 mt-2 w-64 p-3 z-40 space-y-2"
                            on:keydown=move |event: web_sys::KeyboardEvent| {
                                let index = account_item.get_untracked().unwrap_or(0);
                                let next = match event.key().as_str() {
                                    "ArrowDown" => (index + 1) % account_items.len(),
                                    "ArrowUp" => (index + last_item) % account_items.len(),
                                    "Home" => 0,
                                    "End" => last_item,
                                    "Tab" => { close_account(); return; }
                                    _ => return,
                                };
                                event.prevent_default();
                                account_item.set(Some(next));
                            }
                        >
                            <div class="pb-2 border-b border-white/10 space-y-0.5">
                                <p class="text-sm font-semibold text-slate-100 truncate">
                                    {move || context.typed_user().map(|user| user.username).unwrap_or_else(|| context.t("Shell.operator"))}
                                </p>
                                <p class="text-xs text-slate-400 truncate">
                                    {move || {
                                        let user = context.typed_user();
                                        let role = user.as_ref().map(|u| u.role.clone()).unwrap_or_else(|| "user".into());
                                        let email = user.as_ref().map(|u| u.email.trim().to_string()).unwrap_or_default();
                                        if email.is_empty() {
                                            role
                                        } else {
                                            format!("{role} · {email}")
                                        }
                                    }}
                                </p>
                            </div>
                            <button
                                type="button"
                                role="menuitem" tabindex="-1" node_ref=account_items[0]
                                class="w-full text-left text-sm px-3 py-2 rounded-sm hover:bg-[var(--af-control-bg-hover)]"
                                data-testid="header-account-profile"
                                on:click=move |_| {
                                    close_account();
                                    context.navigate_to_subtab(TabId::Settings, "profile");
                                }
                            >
                                {move || context.t("Account & Profile Security")}
                            </button>
                            <button
                                type="button"
                                role="menuitem" tabindex="-1" node_ref=account_items[1]
                                class="w-full text-left text-sm px-3 py-2 rounded-sm hover:bg-[var(--af-control-bg-hover)]"
                                on:click=move |_| {
                                    close_account();
                                    context.navigate_to_subtab(TabId::Settings, "appearance");
                                }
                            >
                                {move || context.t("Configure Display & Preferences")}
                            </button>
                            <button
                                type="button"
                                role="menuitem" tabindex="-1" node_ref=account_items[2]
                                class="w-full text-left text-sm px-3 py-2 rounded-sm text-rose-300 hover:bg-rose-500/10"
                                data-testid="header-account-logout"
                                on:click=move |_| {
                                    close_account();
                                    context.logout();
                                }
                            >
                                {move || context.t("Shell.logout")}
                            </button>
                        </div>
                    </Show>
                </div>
            </div>
        </header>
    }
}

#[component]
pub fn GlobalBanners() -> impl IntoView {
    let context = app();
    view! {
        <div class="min-w-0 max-w-full">
            <Show when=move || matches!(context.connection.get(), ConnectionState::Reconnecting | ConnectionState::Fallback)>
                <div role="status" class="af-notice af-notice-warn mx-4 md:mx-8 my-4">{move || context.t("Shell.reconnecting")}</div>
            </Show>
            {move || context.banners.get().into_iter().enumerate().map(|(index, banner)| view! {
                <div role="alert" class="af-notice af-notice-warn mx-4 my-3 flex justify-between gap-3">
                    <span>{banner}</span>
                    <button
                        aria-label=move || context.t("Shell.dismissBanner")
                        on:click=move |_| context.banners.update(|banners| {
                            if index < banners.len() {
                                banners.remove(index);
                            }
                        })
                    >
                        {shell_icon("close")}
                    </button>
                </div>
            }).collect_view()}
        </div>
    }
}

#[component]
pub fn OnboardingWizard() -> impl IntoView {
    let context = app();
    let open = RwSignal::new(false);
    let domain = RwSignal::new(String::new());
    let dirty = RwSignal::new(false);
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        let settings = context.settings.get();
        open.set(context.is_admin() && !context.is_remote() && settings["setupCompleted"] == false);
        if !settings.is_null() && !dirty.get_untracked() {
            domain.set(settings["baseDomain"].as_str().unwrap_or_default().into());
        }
    });
    let finish = move || {
        if !context.is_admin() || context.is_remote_untracked() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        let mut settings = context.settings.get_untracked();
        // This copy may be old, and a stale revision would block first-run setup.
        if let Some(fields) = settings.as_object_mut() {
            fields.remove("revision");
        }
        settings["setupCompleted"] = json!(true);
        settings["baseDomain"] = json!(domain.get_untracked().trim());
        let epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        spawn_local(async move {
            let result = ApiClient
                .request("/api/v1/admin/settings", "PUT", Some(&settings))
                .await;
            if context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
            {
                return;
            }
            match result {
                Ok(_) => {
                    let _ = context.publish_settings_save(settings);
                    open.set(false);
                    context.toast(context.t("Onboarding.ready"), false);
                }
                Err(e) => context.toast(context.t(&e.message), true),
            }
            busy.set(false);
        });
    };
    view! {
        <Modal open title=Signal::derive(move || context.t("Onboarding.title"))>
            <form on:submit=move |event| { event.prevent_default(); finish(); }>
                <label for="onboarding-domain" class="text-sm">{move || context.t("Onboarding.baseDomain")}</label>
                <p id="onboarding-domain-help" class="text-slate-400 text-sm mt-1">
                    {move || context.t("Onboarding.domainDescription")}
                </p>
                <input
                    id="onboarding-domain" class="af-input w-full my-4"
                    aria-describedby="onboarding-domain-help"
                    placeholder="example.com" prop:value=move || domain.get()
                    on:input=move |event| {
                        dirty.set(true);
                        domain.set(event_target_value(&event));
                    }
                />
                <div class="flex justify-end">
                    <button type="submit" class="af-btn-primary" disabled=move || busy.get()>
                        {move || context.t(if busy.get() { "Common.saving" } else { "Onboarding.enterDashboard" })}
                    </button>
                </div>
            </form>
        </Modal>
    }
}

#[component]
pub fn GlobalCommandPalette() -> impl IntoView {
    let context = app();
    let search_input = NodeRef::<leptos::html::Input>::new();
    let result_list = NodeRef::<leptos::html::Ul>::new();
    let query = RwSignal::new(String::new());
    let results = RwSignal::new(None::<Vec<SearchMatch>>);
    let focused = RwSignal::new(0usize);
    let generation = RwSignal::new(0u64);
    let pool = StoredValue::new_local(WorkerPool::shared());
    Effect::new(move |_| {
        generation.update(|g| *g += 1);
        results.set(None);
        focused.set(0);
        if !context.command_open.get() {
            query.set(String::new());
            return;
        }
        let locale = context.locale.get();
        let query = query.get();
        let ticket = generation.get_untracked();
        let pool = pool.get_value();
        let items = palette_items(context, &locale);
        spawn_local(async move {
            if let WorkerResponse::SearchResults { items } = pool
                .execute(WorkerRequest::FuzzySearch {
                    query,
                    items,
                    limit: 24,
                })
                .await
            {
                if generation.try_get_untracked() == Some(ticket) {
                    results.set(Some(items));
                    if let Some(list) = result_list.get_untracked() {
                        list.set_scroll_top(0);
                    }
                }
            }
        });
    });
    let select = move |id: &str| {
        dispatch_palette_selection(context, id);
        context.command_open.set(false);
    };
    view! {
        <Modal open=context.command_open title=Signal::derive(move || context.t("Shell.commandPalette"))>
            <div>
                <input
                    node_ref=search_input type="search" data-af-autofocus="true"
                    class="af-input w-full"
                    aria-label=move || context.t("Shell.searchCommands")
                    placeholder=move || context.t("Shell.searchPlaceholder")
                    role="combobox" aria-expanded="true" aria-controls="af-command-results"
                    aria-activedescendant=move || {
                        results.with(|rows| rows.as_ref().is_some_and(|rows| !rows.is_empty()))
                            .then(|| format!("af-command-{}", focused.get()))
                    }
                    prop:value=move || query.get()
                    on:input=move |event| query.set(event_target_value(&event))
                    on:keydown=move |event: web_sys::KeyboardEvent| {
                        if event.is_composing() { return; }
                        let index = focused.get_untracked();
                        let len = results.with_untracked(|rows| rows.as_ref().map_or(0, Vec::len));
                        if len == 0 { return; }
                        let next = match event.key().as_str() {
                            "ArrowDown" => (index + 1).min(len - 1),
                            "ArrowUp" => index.saturating_sub(1),
                            "Enter" => {
                                event.prevent_default();
                                if let Some(id) = results.with_untracked(|rows| rows.as_ref()?.get(index).map(|item| item.id.clone())) {
                                    select(&id);
                                }
                                return;
                            }
                            _ => return,
                        };
                        event.prevent_default();
                        focused.set(next);
                        if let Some(option) = result_list.get_untracked()
                            .and_then(|list| list.query_selector(&format!("#af-command-{next}")).ok().flatten())
                        {
                            let options = web_sys::ScrollIntoViewOptions::new();
                            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                            option.scroll_into_view_with_scroll_into_view_options(&options);
                        }
                    }
                />
                <ul node_ref=result_list id="af-command-results" role="listbox"
                    aria-label=move || context.t("Shell.searchCommands")
                    aria-busy=move || results.with(Option::is_none).to_string()
                    class="max-h-[min(20rem,45dvh)] overflow-y-auto mt-3"
                >
                    {move || results.get().unwrap_or_default().into_iter().enumerate().map(|(index, item)| view! {
                        <li
                            role="option" id=format!("af-command-{index}") tabindex="-1"
                            aria-selected=move || (focused.get() == index).to_string()
                            class="af-option w-full text-left px-3 py-2.5"
                            on:click=move |_| select(&item.id)
                        >
                            {item.text}
                        </li>
                    }).collect_view()}
                </ul>
                <p role="status" class="text-sm">{move || {
                    results.with(|rows| rows.as_ref().is_some_and(Vec::is_empty))
                        .then(|| context.t("Shell.noMatchingCommands"))
                }}</p>
                <Show when=move || results.with(|rows| rows.as_ref().is_some_and(Vec::is_empty))>
                    <button type="button" class="af-btn af-flush-start" on:click=move |_| {
                        query.set(String::new());
                        if let Some(input) = search_input.get_untracked() {
                            let _ = input.focus();
                        }
                    }>{move || context.t("Clear search")}</button>
                </Show>
            </div>
        </Modal>
    }
}

#[component]
pub fn NotificationDrawer() -> impl IntoView {
    let context = app();
    let can_write_settings = move || context.can_write_area(PeerArea::Settings);
    let write_reason = move || {
        context
            .area_block_reason(PeerArea::Settings, true)
            .unwrap_or_default()
    };
    view! {
        <Drawer open=context.notifications_open title=Signal::derive(move || context.t("Shell.notifications"))>
            <button
                class="af-btn af-flush-start mb-4"
                disabled=move || !can_write_settings()
                title=write_reason
                on:click=move |_| {
                    if !can_write_settings() {
                        return;
                    }
                    let epoch = context.session_epoch.get_untracked();
                    let server_epoch = context.server_epoch.get_untracked();
                    spawn_local(async move {
                        let result = ApiClient.request("/api/v1/auth/notifications/dismiss-all", "POST", None).await;
                        if context.session_epoch.try_get_untracked() != Some(epoch)
                            || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        {
                            return;
                        }
                        match result {
                            Ok(_) => context.notifications.update(|notes| {
                                for note in notes {
                                    note["read"] = json!(true);
                                }
                            }),
                            Err(error) => context.toast(context.t(&error.message), true),
                        }
                    });
                }
            >
                {move || context.t("Shell.markAllRead")}
            </button>
            <Show
                when=move || !context.notifications.with(Vec::is_empty)
                fallback=move || view! {
                    {move || view! {
                        <af_web_ui::EmptyState title=context.t("Shell.caughtUp") description=context.t("Shell.newActivity")/>
                    }}
                }
            >
                <ul class="divide-y divide-white/10">
                    {move || context.notifications.get().into_iter().map(|note| {
                        let id = note["id"].as_i64().unwrap_or_default();
                        view! {
                            <li class="py-4">
                                <p class="font-medium">
                                    {note["title"].as_str().map(str::to_string).unwrap_or_else(|| context.t("Shell.notification"))}
                                </p>
                                <p class="text-sm text-slate-400 mt-2">{note["message"].as_str().unwrap_or_default().to_string()}</p>
                                <button
                                    class="text-xs text-indigo-300 mt-2 disabled:opacity-50"
                                    disabled=move || !can_write_settings()
                                    title=write_reason
                                    on:click=move |_| {
                                        if !can_write_settings() {
                                            return;
                                        }
                                        let epoch = context.session_epoch.get_untracked();
                                        let server_epoch = context.server_epoch.get_untracked();
                                        spawn_local(async move {
                                            let result = ApiClient.request(&format!("/api/v1/auth/notifications/{id}/read"), "PUT", None).await;
                                            if context.session_epoch.try_get_untracked() != Some(epoch)
                                                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                                            {
                                                return;
                                            }
                                            match result {
                                                Ok(_) => context.notifications.update(|notes| {
                                                    for note in notes.iter_mut().filter(|note| note["id"] == id) {
                                                        note["read"] = json!(true);
                                                    }
                                                }),
                                                Err(error) => context.toast(context.t(&error.message), true),
                                            }
                                        });
                                    }
                                >
                                    {move || context.t("Shell.markRead")}
                                </button>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </Show>
        </Drawer>
    }
}

#[component]
pub fn ToastContainer() -> impl IntoView {
    let context = app();
    view! {
        <div class="af-toasts" aria-live="polite" aria-atomic="false">
            <For each=move || context.toasts.get() key=|toast| toast.id children=move |toast| {
                let rendered_toast = toast.clone();
                view! {
                <div
                    role=if toast.error { "alert" } else { "status" }
                    class=if toast.error { "af-toast af-toast-error" } else { "af-toast" }
                >
                    <span>{move || context.render_toast(&rendered_toast)}</span>
                    <button
                        class="px-2" aria-label=move || context.t("Shell.dismissNotification")
                        on:click=move |_| context.toasts.update(|toasts| toasts.retain(|current| current.id != toast.id))
                    >
                        {shell_icon("close")}
                    </button>
                </div>
                }
            }/>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connection_after_a_gap_refetches_telemetry_history() {
        use ConnectionState::*;
        let refetches = |states: &[ConnectionState]| -> Vec<bool> {
            let mut tracker = HistoryGapTracker::default();
            states
                .iter()
                .map(|&state| tracker.needs_history(state))
                .collect()
        };
        // Mounted views already fetched history, so the first connection refills nothing,
        // and a repeated state is not a new connection.
        assert_eq!(
            refetches(&[Connecting, Connected, Connected]),
            [false, false, false]
        );
        // Every later connection follows a gap in the live samples.
        assert_eq!(
            refetches(&[
                Connecting,
                Connected,
                Reconnecting,
                Connecting,
                Connected,
                Fallback,
                Connected,
                Offline,
                Connected,
            ]),
            [false, false, false, false, true, false, true, false, true]
        );
        // A first attempt that fails leaves a gap since the views loaded history.
        assert_eq!(
            refetches(&[Connecting, Reconnecting, Fallback, Connected]),
            [false, false, false, true]
        );
        // With the socket disabled, polling never connects and never refetches.
        assert_eq!(refetches(&[Fallback, Fallback]), [false, false]);
    }

    #[test]
    fn aborted_refresh_cannot_clear_replacement() {
        let owner = Owner::new();
        owner.with(|| {
            let (first, _) = AbortHandle::new_pair();
            let revisions = ShellRefreshState {
                request: RwSignal::new(1),
                metrics: RwSignal::new(0),
                in_flight: StoredValue::new_local(Some((1, first.clone()))),
            };
            abort_shell_refresh(revisions);
            assert!(first.is_aborted());

            let (second, _) = AbortHandle::new_pair();
            revisions.in_flight.set_value(Some((2, second.clone())));
            revisions.finish(1);
            assert!(revisions.in_flight.with_value(Option::is_some));
            abort_shell_refresh(revisions);
            assert!(second.is_aborted());

            let (third, _) = AbortHandle::new_pair();
            revisions.in_flight.set_value(Some((3, third)));
            revisions.finish(3);
            assert!(revisions.in_flight.with_value(Option::is_none));
        });
    }

    #[test]
    fn avatar_src_rejects_script_and_protocol_relative_urls() {
        assert_eq!(
            safe_avatar_src("/api/v1/auth/profile/avatar"),
            Some("/api/v1/auth/profile/avatar".into())
        );
        assert_eq!(
            safe_avatar_src("https://example.com/a.png"),
            Some("https://example.com/a.png".into())
        );
        assert_eq!(
            safe_avatar_src("data:image/png;base64,YQ=="),
            Some("data:image/png;base64,YQ==".into())
        );
        assert_eq!(
            safe_avatar_src("blob:https://example.com/550e8400-e29b-41d4-a716-446655440000"),
            Some("blob:https://example.com/550e8400-e29b-41d4-a716-446655440000".into())
        );
        assert_eq!(safe_avatar_src("http://example.com/a.png"), None);
        assert_eq!(safe_avatar_src("//evil.example/a.png"), None);
        assert_eq!(safe_avatar_src("javascript:alert(1)"), None);
        assert_eq!(safe_avatar_src("data:image/svg+xml,<svg/>"), None);
        assert_eq!(safe_avatar_src("   "), None);
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn account_avatar_src_stays_on_local_server_and_enforces_allowlist() {
        let _guard = ActiveServerGuard::new(None);
        assert_eq!(
            account_avatar_src("/api/v1/auth/profile/avatar"),
            Some("/api/v1/auth/profile/avatar".into())
        );

        af_web_core::api::set_active_server(Some("media-2".into()));
        assert_eq!(
            account_avatar_src("/api/v1/auth/profile/avatar"),
            Some("/api/v1/auth/profile/avatar".into())
        );
        assert_eq!(
            account_avatar_src("/api/v1/auth/profile/avatar?v=2"),
            Some("/api/v1/auth/profile/avatar?v=2".into())
        );
        assert_eq!(
            account_avatar_src("/img/avatar.png"),
            Some("/img/avatar.png".into())
        );
        assert_eq!(
            account_avatar_src("https://example.com/a.png"),
            Some("https://example.com/a.png".into())
        );
        assert_eq!(
            account_avatar_src("data:image/png;base64,YQ=="),
            Some("data:image/png;base64,YQ==".into())
        );
        assert_eq!(
            account_avatar_src("blob:https://example.com/550e8400-e29b-41d4-a716-446655440000"),
            Some("blob:https://example.com/550e8400-e29b-41d4-a716-446655440000".into())
        );
        for unsafe_url in [
            "http://example.com/a.png",
            "//evil.example/api/v1/auth/profile/avatar",
            "/\\evil.example/api/v1/auth/profile/avatar",
            "/api/v1/auth/profile/../secret",
            "javascript:alert(1)",
            "data:image/svg+xml,<svg/>",
            "   ",
        ] {
            assert_eq!(account_avatar_src(unsafe_url), None, "{unsafe_url}");
        }
    }

    #[test]
    fn command_palette_includes_role_appropriate_actions_and_dispatches_subtabs() {
        Owner::new().with(|| {
            let context = AppContext::new();
            context
                .user
                .set(Some(json!({"id": 2, "username": "member", "role": "user"})));
            let user_items = palette_items(context, "en");
            assert!(user_items.iter().any(|i| i.id == "action:toggle-theme"));
            assert!(user_items.iter().any(|i| i.id == "action:settings-profile"));
            assert!(user_items
                .iter()
                .any(|i| i.id == "action:services-attention"));
            assert!(!user_items.iter().any(|i| i.id == "action:mcbrowser-policy"));

            dispatch_palette_selection(context, "action:settings-profile");
            assert_eq!(context.tab.get_untracked(), TabId::Settings);
            assert_eq!(
                context.take_pending_subtab(TabId::Settings).as_deref(),
                Some("profile")
            );

            dispatch_palette_selection(context, "action:settings-display");
            assert_eq!(context.tab.get_untracked(), TabId::Settings);
            assert_eq!(
                context.take_pending_subtab(TabId::Settings).as_deref(),
                Some("appearance")
            );

            // The retired Notifications destination opens its Settings subtab.
            dispatch_palette_selection(context, "notifications");
            assert_eq!(context.tab.get_untracked(), TabId::Settings);
            assert_eq!(
                context.take_pending_subtab(TabId::Settings).as_deref(),
                Some("notifications")
            );

            context
                .user
                .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
            let admin_items = palette_items(context, "en");
            assert!(admin_items
                .iter()
                .any(|i| i.id == "action:mcbrowser-policy"));
            dispatch_palette_selection(context, "action:mcbrowser-policy");
            assert_eq!(context.tab.get_untracked(), TabId::McBrowser);
            assert_eq!(
                context.take_pending_subtab(TabId::McBrowser).as_deref(),
                Some("policy")
            );
        });
    }
}
