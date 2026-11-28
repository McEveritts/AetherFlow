//! Service inventory and guarded administrator controls.
mod helpers;
mod launch;
mod logs;
mod restart;

#[cfg(test)]
pub(crate) use self::helpers::launch_url_with_host;
use self::helpers::*;
pub(crate) use self::helpers::{
    external_access_target, launch_url_for_server, mediaflow_launch_url_for_server,
    safe_release_url,
};
pub(crate) use self::launch::launch_app;
pub(crate) use self::logs::ServiceLogsModal;
use self::restart::{CoreRestartPhase, CoreRestartTracker};
use crate::state::{app, run_resource_read, ApiResource, PeerArea, ResourceReads, TabId};
use crate::tabs::l10n::{
    tt, tt_with, ActionMenu, Badge, ConfirmDialog, EmptyState, SearchInput, Section,
};
use af_web_core::api::ApiClient;
use af_web_ui::use_worker_rows;
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

fn use_services_inventory() -> ApiResource {
    let context = app();
    let resource = ApiResource {
        data: RwSignal::new(Value::Null),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let generation = RwSignal::new(0u64);
    let reads = StoredValue::new_local(ResourceReads::default());
    on_cleanup(move || reads.update_value(|reads| reads.cancel()));
    Effect::new(move |_| {
        let epoch = context.session_epoch.get();
        let server_epoch = context.server_epoch.get();
        let can_read = context.can_read_area(PeerArea::Services);
        let grant_epoch = context.area_revocation_epoch(PeerArea::Services);
        let revision = resource.revision.get();
        generation.update(|generation| *generation = generation.wrapping_add(1));
        let ticket = generation.get_untracked();
        if !can_read {
            reads.update_value(|reads| reads.cancel());
            resource.data.set(Value::Null);
            resource.error.set(None);
            resource.loading.set(false);
            return;
        }
        let request = context.begin_services_request();
        resource.loading.set(true);
        resource.error.set(None);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let work = async {
                if generation.try_get_untracked() != Some(ticket)
                    || resource.revision.try_get_untracked() != Some(revision)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Services) != grant_epoch
                    || !context.can_read_area_untracked(PeerArea::Services)
                {
                    return None;
                }
                Some(ApiClient.get("/api/v1/auth/services").await)
            };
            let Some(Some(result)) = run_resource_read(job, work).await else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || resource.revision.try_get_untracked() != Some(revision)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != grant_epoch
                || !context.can_read_area_untracked(PeerArea::Services)
            {
                return;
            }
            match result {
                Ok(value) => {
                    if context.finish_services_request(request, value.clone()) {
                        resource.data.set(value);
                    }
                    resource.error.set(None);
                }
                Err(error) => {
                    if !matches!(error.code.as_deref(), Some("SERVER_CHANGED" | "ABORTED")) {
                        resource.error.set(Some(error));
                    }
                }
            }
            resource.loading.set(false);
        });
    });
    resource
}

#[component]
pub fn ServicesTab() -> impl IntoView {
    let context = app();
    let inventory = use_services_inventory();
    let query = RwSignal::new(String::new());
    let status = RwSignal::new(
        context
            .take_pending_subtab(TabId::Services)
            .unwrap_or_else(|| "all".to_string()),
    );
    Effect::new(move |_| {
        context.pending_subtab.track();
        if let Some(target) = context.take_pending_subtab(TabId::Services) {
            status.set(target);
        }
    });
    let selected = RwSignal::new(None::<Value>);
    let logs_open = RwSignal::new(false);
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Services);
        if !context.is_admin() || !context.can_read_area(PeerArea::Services) {
            logs_open.set(false);
            selected.set(None);
        }
    });
    let rows = Signal::derive(move || context.services.with(service_rows));
    let searched = use_worker_rows(
        rows,
        query.into(),
        vec![
            "name".into(),
            "id".into(),
            "status".into(),
            "version".into(),
        ],
    );
    let filtered = Memo::new(move |_| {
        let status = status.get();
        searched
            .get()
            .into_iter()
            .filter(|v| match status.as_str() {
                "core" => core_service(v),
                "attention" => attention(v),
                "running" => running(v),
                "stopped" => !running(v) && !attention(v),
                "updates" => has_available_update(v),
                _ => true,
            })
            .collect::<Vec<_>>()
    });
    let updates_count = Signal::derive(move || {
        rows.with(|list| list.iter().filter(|v| has_available_update(v)).count())
    });
    let checking_updates = RwSignal::new(false);
    let check_all_ticket = RwSignal::new(0u64);
    let checking_units = RwSignal::new(std::collections::BTreeSet::<String>::new());
    let updating_units = RwSignal::new(std::collections::BTreeSet::<String>::new());
    let marketplace_write_epoch = RwSignal::new(0u64);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Marketplace);
        check_all_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        marketplace_write_epoch.update(|epoch| *epoch = epoch.wrapping_add(1));
        checking_updates.set(false);
        checking_units.set(std::collections::BTreeSet::new());
        updating_units.set(std::collections::BTreeSet::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Marketplace) {
            check_all_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            marketplace_write_epoch.update(|epoch| *epoch = epoch.wrapping_add(1));
            checking_updates.set(false);
            checking_units.set(std::collections::BTreeSet::new());
            updating_units.set(std::collections::BTreeSet::new());
        }
    });
    let refresh = Callback::new(move |()| inventory.refresh());
    let restarts = CoreRestartTracker::start_polling(context, refresh);
    let check_all_updates = move |_| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || checking_updates.get_untracked()
        {
            return;
        }
        check_all_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = check_all_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            true,
            true,
            check_all_ticket,
            ticket,
        );
        checking_updates.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(
            checking_updates,
            check_all_ticket,
            ticket,
        );
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/packages/updates/check", None)
                .await;
            if checking_updates.is_disposed() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(payload) => {
                    let count = payload["updates_available"].as_u64().unwrap_or_else(|| {
                        payload["updates"]
                            .as_array()
                            .map(|items| {
                                items
                                    .iter()
                                    .filter(|item| item["update_available"] == true)
                                    .count() as u64
                            })
                            .unwrap_or(0)
                    });
                    if count > 0 {
                        context.toast(
                            tt_with(
                                context,
                                "{count} application updates available.",
                                &[("count", &count.to_string())],
                            ),
                            false,
                        );
                    } else {
                        context.toast(
                            tt(context, "All installed applications are up to date."),
                            false,
                        );
                    }
                    if context.can_read_area_untracked(PeerArea::Services) {
                        inventory.refresh();
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    view! {
        <section class="py-5 space-y-5 min-w-0 max-w-full">
            <header class="af-canvas-section flex flex-wrap items-start justify-between gap-4 pb-4">
                <div>
                    <h2 class="text-2xl font-semibold">
                        {move || tt(context, "Tabs.servicesHeading")}
                    </h2>
                    <p class="text-slate-400 text-sm mt-2">
                        {move || tt(context, "Services.subtitle")}
                    </p>
                </div>
                <div class="flex flex-wrap gap-1">
                    <Show when=move || context.is_admin()>
                        <button
                            type="button"
                            class="af-btn px-3 py-2"
                            disabled=move || {
                                checking_updates.get()
                                    || !context.can_write_area(PeerArea::Marketplace)
                            }
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Marketplace, true)
                                    .unwrap_or_default()
                            }
                            on:click=check_all_updates
                        >
                            {move || {
                                if checking_updates.get() {
                                    tt(context, "Marketplace.checkingUpdates")
                                } else {
                                    tt(context, "Marketplace.checkUpdates")
                                }
                            }}
                        </button>
                    </Show>
                    <button
                        type="button"
                        class="af-btn px-3 py-2"
                        disabled=move || {
                            inventory.loading.get() || !context.can_read_area(PeerArea::Services)
                        }
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if context.can_read_area_untracked(PeerArea::Services) {
                                inventory.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh services")
                    >
                        {move || tt(context, "Common.refresh")}
                    </button>
                </div>
            </header>
            <Show when=move || !context.can_read_area(PeerArea::Services)>
                <p
                    role="status"
                    class="af-notice af-notice-warn text-sm"
                >
                    {move || {
                        context
                            .area_block_reason(PeerArea::Services, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <SearchInput value=query placeholder="Search services" />
            <div
                role="group"
                aria-label=move || tt(context, "Service status filters")
                class="af-segmented"
            >
                {[
                    ("all", "Common.all"),
                    ("running", "Common.running"),
                    ("stopped", "Common.stopped"),
                    ("attention", "Services.attentionFailed"),
                    ("core", "Services.core"),
                    ("updates", "Services.updates"),
                ]
                    .into_iter()
                    .map(|(key, label)| {
                        view! {
                            <button
                                type="button"
                                class="af-tab"
                                class:af-tab-active=move || status.get() == key
                                aria-pressed=move || (status.get() == key).to_string()
                                on:click=move |_| status.set(key.into())
                            >
                                {move || tt(context, label)}
                                {if key == "updates" {
                                    Some(view! {
                                        <Show when=move || { updates_count.get() > 0 }>
                                            <span class="af-count text-amber-300">
                                                {move || updates_count.get().to_string()}
                                            </span>
                                        </Show>
                                    })
                                } else {
                                    None
                                }}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <Show when=move || inventory.error.get().is_some()>
                <p role="alert" class="af-notice af-notice-danger">
                    {move || inventory.error.get().map(|e| tt(context, &e.message))}
                    <button
                        type="button"
                        class="ml-3 underline min-h-9 py-1.5 px-2 rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--af-focus-ring)]"
                        on:click=move |_| inventory.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </p>
            </Show>
            <Show when=move || inventory.loading.get() && rows.with(Vec::is_empty)>
                <p role="status" class="text-slate-400">
                    {move || tt(context, "Services.loading")}
                </p>
            </Show>
            <Show when=move || {
                context.is_admin()
                    && (!restarts.receipts.with(std::collections::BTreeMap::is_empty)
                        || restarts.notice.get().is_some())
            }>
                <div class="af-notice af-notice-info space-y-2 text-sm">
                    {move || {
                        restarts
                            .notice
                            .get()
                            .map(|notice| {
                                if notice.is_error {
                                    view! {
                                        <p role="alert" class="text-rose-300">
                                            {notice.message}
                                        </p>
                                    }
                                    .into_any()
                                } else {
                                    view! {
                                        <p role="status" class="text-cyan-300">
                                            {notice.message}
                                        </p>
                                    }
                                    .into_any()
                                }
                            })
                    }}
                    {move || {
                        restarts
                            .receipts
                            .get()
                            .into_values()
                            .map(|entry| {
                                let phase_key = match entry.phase {
                                    CoreRestartPhase::WaitingForJob => {
                                        "Waiting for systemd restart job completion"
                                    }
                                    CoreRestartPhase::WaitingForReadiness => {
                                        "Confirming API and database readiness"
                                    }
                                };
                                view! {
                                    <p class="text-xs text-slate-300 break-all">
                                        {tt_with(
                                            context,
                                            "{service} · Receipt: {receipt} · {phase}",
                                            &[
                                                ("service", &entry.label),
                                                ("receipt", &entry.job_unit),
                                                ("phase", &tt(context, phase_key)),
                                            ],
                                        )}
                                    </p>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </Show>
            {[
                ("core", "Services.corePlatform"),
                ("running", "Services.managedApplications"),
                ("attention", "Services.needsAttention"),
                ("stopped", "Services.inactiveUnits"),
            ]
                .into_iter()
                .map(|(key, title)| {
                    view! {
                        <Section title=Signal::derive(move || tt(context, title))>
                            <div class="af-hairline-grid md:grid-cols-2 xl:grid-cols-3">
                                <For
                                    each=move || {
                                        filtered
                                            .get()
                                            .into_iter()
                                            .filter(|v| group(v) == key)
                                            .collect::<Vec<_>>()
                                    }
                                    key=|v| field(v, &["slug", "id", "name"])
                                    children=move |row| {
                                        let id = field(&row, &["slug", "id", "name"]);
                                        view! {
                                            <ServiceCard
                                                id
                                                rows
                                                refresh
                                                selected
                                                logs_open
                                                restarts
                                                checking_units
                                                updating_units
                                                marketplace_write_epoch
                                            />
                                        }
                                    }
                                />
                            </div>
                            <Show when=move || {
                                !filtered.with(|rows| rows.iter().any(|v| group(v) == key))
                            }>
                                <p class="text-xs text-slate-500 py-3">
                                    {move || tt(
                                        context,
                                        "No services in this group match the current filters.",
                                    )}
                                </p>
                            </Show>
                        </Section>
                    }
                })
                .collect_view()}
            <Show when=move || !inventory.loading.get() && filtered.with(Vec::is_empty)>
                <EmptyState
                    title="No matching services"
                    description="Change the search or status filter, or refresh the inventory."
                />
            </Show>
            <Show when=move || {
                logs_open.get()
                    && selected.with(Option::is_some)
                    && context.is_admin()
                    && context.can_read_area(PeerArea::Services)
            }>
                <ServiceLogsModal open=logs_open service=selected />
            </Show>
        </section>
    }
}

#[component]
fn ServiceCard(
    id: String,
    rows: Signal<Vec<Value>>,
    refresh: Callback<()>,
    selected: RwSignal<Option<Value>>,
    logs_open: RwSignal<bool>,
    restarts: CoreRestartTracker,
    checking_units: RwSignal<std::collections::BTreeSet<String>>,
    updating_units: RwSignal<std::collections::BTreeSet<String>>,
    marketplace_write_epoch: RwSignal<u64>,
) -> impl IntoView {
    let context = app();
    let id = StoredValue::new(id);
    let is_restarting = Signal::derive(move || restarts.is_restarting(&id.get_value()));
    let info = Signal::derive(move || {
        rows.with(|rows| {
            rows.iter()
                .find(|v| field(v, &["slug", "id", "name"]) == id.get_value())
                .cloned()
                .unwrap_or(Value::Null)
        })
    });
    let busy = RwSignal::new(String::new());
    let action_ticket = RwSignal::new(0u64);
    let img_failed = RwSignal::new(false);
    let confirm_action = RwSignal::new(None::<&'static str>);
    let confirm_open = RwSignal::new(false);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(String::new());
        confirm_open.set(false);
        confirm_action.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Services) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(String::new());
            confirm_open.set(false);
            confirm_action.set(None);
        }
    });
    Effect::new(move |_| {
        if !confirm_open.get() {
            confirm_action.set(None);
        }
    });
    Effect::new(move |_| {
        info.with(|v| field(v, &["id"]));
        img_failed.set(false);
    });
    let action = move |action: &'static str| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Services)
            || !busy.get_untracked().is_empty()
            || is_restarting.get_untracked()
        {
            return;
        }
        let row = info.get_untracked();
        if shared_vhost(&row) || row["managed_by"] == "embedded" {
            return;
        }
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = action_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Services,
            true,
            true,
            action_ticket,
            ticket,
        );
        let target = field(&row, &["id", "process", "slug"]);
        let label = field(&row, &["name", "slug", "id"]);
        let process = field(&row, &["id", "process", "slug"]);
        let manager = field(&row, &["managed_by"]);
        let manager = if manager.is_empty() {
            "systemd".into()
        } else {
            manager
        };
        busy.set(action.into());
        let mut busy_guard =
            crate::tabs::busy::ValueBusyGuard::for_generation(busy, action_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/services/{}/control",
                        js_sys::encode_uri_component(&target)
                    ),
                    Some(&json!({"action":action,"managed_by":manager,"process":process})),
                )
                .await;
            if busy.is_disposed() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(receipt) => {
                    if receipt["status"] == "accepted" {
                        restarts.track_accepted(
                            context,
                            id.get_value(),
                            target,
                            label,
                            &receipt,
                            refresh,
                        );
                    } else {
                        context.toast(
                            tt_with(
                                context,
                                "{action} completed for {target}",
                                &[
                                    ("action", &(tt(context, action)).to_string()),
                                    ("target", &(target).to_string()),
                                ],
                            ),
                            false,
                        );
                        refresh.run(());
                    }
                }
                Err(e) => {
                    context.toast(tt(context, &e.message), true);
                    refresh.run(());
                }
            }
        });
    };
    let launch = Signal::derive(move || {
        let is_remote = context.is_remote();
        let can_read_settings = !is_remote || context.can_read_area(PeerArea::Settings);
        info.with(|v| {
            if can_read_settings {
                context
                    .settings
                    .with(|settings| launch_url_for_server(v, settings, is_remote))
            } else {
                launch_url_for_server(v, &Value::Null, is_remote)
            }
        })
    });
    let status_label = Signal::derive(move || {
        if is_restarting.get() {
            format!("{}…", tt(context, "Restart"))
        } else if busy.get().is_empty() {
            info.with(|value| {
                let status = field(value, &["status"]);
                tt(
                    context,
                    match status.as_str() {
                        "running" => "Services.statusRunning",
                        "stopped" => "Services.statusStopped",
                        "failed" => "Services.statusFailed",
                        "Integrated" | "integrated" => "Services.badgeIntegrated",
                        _ => &status,
                    },
                )
            })
        } else {
            let label = match busy.get().as_str() {
                "start" => "Start",
                "stop" => "Stop",
                _ => "Restart",
            };
            format!("{}…", tt(context, label))
        }
    });
    let trigger_check_update = move |_| {
        let pkg_id = info.with_untracked(|v| field(v, &["id"]));
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || pkg_id.is_empty()
            || info.with_untracked(core_service)
            || checking_units.with_untracked(|set| set.contains(&pkg_id))
        {
            return;
        }
        let write_epoch = marketplace_write_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            true,
            true,
            marketplace_write_epoch,
            write_epoch,
        );
        checking_units.update(|set| {
            set.insert(pkg_id.clone());
        });
        let mut busy_guard = crate::tabs::busy::SetBusyGuard::for_generation(
            checking_units,
            pkg_id.clone(),
            marketplace_write_epoch,
            write_epoch,
        );
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/packages/{}/check-update",
                        js_sys::encode_uri_component(&pkg_id)
                    ),
                    None,
                )
                .await;
            if checking_units.is_disposed() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(data) => {
                    if !field(&data, &["error", "last_error"]).is_empty() {
                        context.toast(tt(context, &field(&data, &["error", "last_error"])), true);
                    } else if data["update_available"] == true {
                        let latest = field(&data, &["latest_version"]);
                        context.toast(
                            tt_with(
                                context,
                                "Update available for {id}: {version}",
                                &[
                                    ("id", &pkg_id),
                                    (
                                        "version",
                                        &format!("v{}", latest.trim_start_matches(['v', 'V'])),
                                    ),
                                ],
                            ),
                            false,
                        );
                    } else {
                        context.toast(
                            tt_with(context, "{id} is up to date.", &[("id", &pkg_id)]),
                            false,
                        );
                    }
                    if context.can_read_area_untracked(PeerArea::Services) {
                        refresh.run(());
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let trigger_update = move |_| {
        let pkg_id = info.with_untracked(|v| field(v, &["id"]));
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || pkg_id.is_empty()
            || info.with_untracked(core_service)
            || updating_units.with_untracked(|set| set.contains(&pkg_id))
        {
            return;
        }
        let write_epoch = marketplace_write_epoch.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Marketplace,
            true,
            true,
            marketplace_write_epoch,
            write_epoch,
        );
        let target_version = info.with_untracked(|v| field(v, &["latest_version"]));
        updating_units.update(|set| {
            set.insert(pkg_id.clone());
        });
        let mut busy_guard = crate::tabs::busy::SetBusyGuard::for_generation(
            updating_units,
            pkg_id.clone(),
            marketplace_write_epoch,
            write_epoch,
        );
        spawn_local(async move {
            let body = if target_version.is_empty() {
                Value::Null
            } else {
                json!({ "expected_target_version": target_version })
            };
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/packages/{}/update",
                        js_sys::encode_uri_component(&pkg_id)
                    ),
                    (!body.is_null()).then_some(&body),
                )
                .await;
            if updating_units.is_disposed() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    context.toast(
                        tt_with(context, "Update started for {id}", &[("id", &pkg_id)]),
                        false,
                    );
                    if context.can_read_area_untracked(PeerArea::Services) {
                        refresh.run(());
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let on_confirm_control = Callback::new(move |(): ()| {
        if let Some(op) = confirm_action.get_untracked() {
            confirm_open.set(false);
            confirm_action.set(None);
            action(op);
        }
    });
    let open_logs = move |_| {
        if context.is_admin() && context.can_read_area(PeerArea::Services) {
            selected.set(Some(info.get_untracked()));
            logs_open.set(true);
        }
    };
    view! {
        <article class="af-tile af-service-tile space-y-4">
            <div class="flex gap-3 justify-between items-start">
                <div class="flex items-start gap-3 min-w-0">
                    {move || {
                        info.with(safe_service_icon).filter(|_| !img_failed.get()).map(|src| {
                            let alt = info.with(|v| field(v, &["name", "slug", "id"]));
                            view! {
                                <img
                                    src=src
                                    alt=alt
                                    class="h-8 w-8 object-contain shrink-0"
                                    on:error=move |_| img_failed.set(true)
                                />
                            }
                        })
                    }}
                    <div class="min-w-0">
                        <h3 class="font-semibold break-words">
                            {move || info.with(|v| field(v, &["name", "slug", "id"]))}
                        </h3>
                        <p class="text-xs text-slate-500 break-all mt-1">
                            {move || info.with(|value| {
                                service_subtitle(value).split(" · ")
                                    .map(|label| tt(context, label))
                                    .collect::<Vec<_>>().join(" · ")
                            })}
                        </p>
                        <Show when=move || info.with(|value| value["managed_by"] == "embedded")>
                            <Badge
                                label=Signal::derive(move || tt(context, "Services.badgeIntegrated"))
                                tone="indigo"
                            />
                        </Show>
                    </div>
                </div>
                <span class="flex flex-wrap items-center justify-end gap-x-3 gap-y-1 shrink-0">
                    <Show when=move || info.with(|value| attention(value) && !running(value))>
                        <Badge label=status_label tone="danger" />
                    </Show>
                    <Show when=move || info.with(running)>
                        <Badge label=status_label tone="success" />
                    </Show>
                    <Show when=move || info.with(|value| running(value) && attention(value))>
                        <Badge label=Signal::derive(move || tt(context, "Needs attention")) tone="warning" />
                    </Show>
                    <Show when=move || info.with(|value| !attention(value) && !running(value))>
                        <Badge label=status_label tone="muted" />
                    </Show>
                </span>
            </div>
            <dl class="grid grid-cols-2 gap-3 text-xs">
                <div>
                    <dt class="text-slate-500">{move || tt(context, "Version")}</dt>
                    <dd class="text-slate-300 mt-1 break-all flex flex-wrap items-center gap-1.5">
                        <span>
                            {move || {
                                info.with(|v| {
                                    let version = field(v, &["installed_version", "version"]);
                                    if version.is_empty() { tt(context, "Unreported") } else { tt(context, &version) }
                                })
                            }}
                        </span>
                        <Show when=move || info.with(has_available_update)>
                            {move || {
                                info.with(|v| {
                                    let latest = field(v, &["latest_version"]);
                                    let badge_text = if latest.is_empty() {
                                        tt(context, "Update available")
                                    } else {
                                        tt_with(
                                            context,
                                            "Update {version}",
                                            &[("version", &format!("v{}", latest.trim_start_matches(['v', 'V'])))],
                                        )
                                    };
                                    match safe_release_url(v) {
                                        Some(url) => view! {
                                            <a
                                                href=url
                                                target="_blank"
                                                rel="noopener noreferrer"
                                                title=move || tt(context, "View release notes")
                                                class="text-amber-300 underline hover:text-amber-200 font-semibold"
                                            >
                                                {badge_text}
                                            </a>
                                        }
                                        .into_any(),
                                        None => view! {
                                            <span class="text-amber-300 font-semibold">{badge_text}</span>
                                        }
                                        .into_any(),
                                    }
                                })
                            }}
                        </Show>
                    </dd>
                </div>
                <div>
                    <dt class="text-slate-500">{move || tt(context, "Uptime")}</dt>
                    <dd class="text-slate-300 mt-1">{move || info.with(|info| uptime_text(&crate::tabs::l10n::locale(context), info))}</dd>
                </div>
                {move || {
                    info.with(|v| {
                        let reassigned = reassigned_default_port(v);
                        resource_metrics(v)
                            .into_iter()
                            .map(|(label, value)| {
                                let default_badge = if label == "Port" {
                                    reassigned.map(|(_, def)| format!("def :{def}"))
                                } else {
                                    None
                                };
                                view! {
                                    <div>
                                        <dt class="text-slate-500">{move || tt(context, label)}</dt>
                                        <dd class="text-slate-300 mt-1 flex flex-wrap items-center gap-1.5">
                                            <span>{move || tt(context, &value)}</span>
                                            {default_badge.map(|badge| view! {
                                                <span
                                                    class="af-tag font-mono"
                                                    title=move || tt(context, "Dynamically reassigned from default port")
                                                >
                                                    {badge}
                                                </span>
                                            })}
                                        </dd>
                                    </div>
                                }
                            })
                            .collect_view()
                    })
                }}
            </dl>
            <Show when=move || info.with(|v| !core_service(v) && !field(v, &["update_error"]).is_empty())>
                <p role="note" class="text-xs text-rose-300 break-words">
                    {move || info.with(|v| {
                        tt_with(
                            context,
                            "Update check failed: {error}",
                            &[("error", &field(v, &["update_error"]))],
                        )
                    })}
                </p>
            </Show>
            <Show when=move || info.with(is_failed_install)>
                <div role="status" class="af-notice af-notice-danger text-xs space-y-1">
                    <p class="font-semibold">
                        {move || tt(context, "Install failed — rollback or recovery is unconfirmed.")}
                    </p>
                    <p class="break-words">
                        {move || info.with(|v| {
                            let msg = field(&v["last_job"], &["sanitized_summary", "message"]);
                            if msg.is_empty() {
                                tt(context, "Inspect installation failure logs before starting or restarting.")
                            } else {
                                msg
                            }
                        })}
                    </p>
                </div>
            </Show>
            <Show when=move || info.with(|v| {
                !is_failed_install(v)
                    && !field(&v["last_job"], &["status"]).is_empty()
                    && field(&v["last_job"], &["status"]) != "completed"
            })>
                <p role="status" class="text-xs text-rose-300 break-words">
                    {move || info.with(|v| {
                        let last = &v["last_job"];
                        let act = field(last, &["action"]);
                        let st = field(last, &["status"]);
                        let msg = field(last, &["sanitized_summary", "message"]);
                        if msg.is_empty() {
                            tt_with(context, "Last {action}: {status}", &[("action", &tt(context, &act)), ("status", &tt(context, &st))])
                        } else {
                            tt_with(context, "Last {action}: {status} — {message}", &[("action", &tt(context, &act)), ("status", &tt(context, &st)), ("message", &msg)])
                        }
                    })}
                </p>
            </Show>
            <Show when=move || info.with(|v| v["components"].as_array().is_some_and(|c| c.len() > 1))>
                <ul
                    aria-label=move || tt(context, "Service components")
                    class="divide-y divide-[var(--af-rule-soft)] text-xs text-slate-400"
                >
                    {move || {
                        info.with(|v| {
                            v["components"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default()
                                .into_iter()
                                .map(|component| {
                                    let comp_unit = field(&component, &["unit"]);
                                    let comp_status = field(&component, &["status"]);
                                    let comp_role = field(&component, &["role"]);
                                    let unit_for_logs = comp_unit.clone();
                                    let unit_title = tt_with(
                                        context,
                                        "View logs for {unit}",
                                        &[("unit", &comp_unit)],
                                    );
                                    view! {
                                        <li class="flex items-center justify-between gap-2 py-1.5 min-w-0">
                                            <span class="break-all">
                                                {format!(
                                                    "{}: {} ({})",
                                                    comp_unit,
                                                    if comp_status.is_empty() { "unknown" } else { &comp_status },
                                                    if comp_role.is_empty() { "required" } else { &comp_role },
                                                )}
                                            </span>
                                            {context.is_admin().then(|| view! {
                                                <button
                                                    type="button"
                                                    class="af-btn px-2 py-1 text-xs shrink-0"
                                                    disabled=move || !context.can_read_area(PeerArea::Services)
                                                    title=move || {
                                                        context
                                                            .area_block_reason(PeerArea::Services, false)
                                                            .unwrap_or_else(|| unit_title.clone())
                                                    }
                                                    on:click=move |_| {
                                                        if !context.can_read_area(PeerArea::Services) {
                                                            return;
                                                        }
                                                        let mut row = info.get_untracked();
                                                        row["initial_unit"] = json!(unit_for_logs.clone());
                                                        selected.set(Some(row));
                                                        logs_open.set(true);
                                                    }
                                                >
                                                    {move || tt(context, "Logs")}
                                                </button>
                                            })}
                                        </li>
                                    }
                                })
                                .collect_view()
                        })
                    }}
                </ul>
            </Show>
            <div class="af-actions">
                {move || {
                    launch
                        .get()
                        .map(|url| {
                            let destination = url.clone();
                            view! {
                                <a
                                    class="inline-flex af-btn px-3 py-2 items-center text-xs max-w-full break-all"
                                    data-tone="accent"
                                    href=url
                                    on:click=move |event| info.with_untracked(|service| {
                                        launch_app(context, event, service, &destination);
                                    })
                                    target="_blank"
                                    rel="noopener noreferrer"
                                >
                                    {move || tt(context, "Open App")}
                                </a>
                            }
                        })
                }}
                <Show when=move || context.is_admin() && launch.with(Option::is_none)>
                    <button
                        type="button"
                        class="af-btn px-3 py-2 text-xs"
                        disabled=move || !context.can_read_area(PeerArea::Services)
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }
                        on:click=open_logs
                    >
                        {move || tt(context, "Logs")}
                    </button>
                </Show>
                <Show when=move || context.is_admin() && info.with(has_available_update)>
                    <button
                        type="button"
                        class="af-btn-primary px-3 py-2 text-xs"
                        disabled=move || {
                            !context.can_write_area(PeerArea::Marketplace)
                                || !busy.get().is_empty()
                                || is_restarting.get()
                                || updating_units.with(|set| set.contains(&info.with(|v| field(v, &["id"]))))
                        }
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Marketplace, true)
                                .unwrap_or_default()
                        }
                        on:click=trigger_update
                    >
                        {move || {
                            let pid = info.with(|v| field(v, &["id"]));
                            let name = info.with(|v| field(v, &["name", "slug", "id"]));
                            if updating_units.with(|set| set.contains(&pid)) {
                                tt(context, "Updating…")
                            } else {
                                tt_with(context, "Update {name}", &[("name", &name)])
                            }
                        }}
                    </button>
                </Show>
                <Show when=move || context.is_admin()>
                    <ActionMenu label=Signal::derive(move || {
                        let name = info.with(|v| field(v, &["name", "slug", "id"]));
                        tt_with(context, "More actions for {name}", &[("name", &name)])
                    })>
                        <Show when=move || launch.with(Option::is_some)>
                            <button
                                type="button"
                                class="af-btn"
                                disabled=move || !context.can_read_area(PeerArea::Services)
                                title=move || {
                                    context
                                        .area_block_reason(PeerArea::Services, false)
                                        .unwrap_or_default()
                                }
                                on:click=open_logs
                            >
                                {move || tt(context, "Logs")}
                            </button>
                        </Show>
                        {[("start", "Start"), ("stop", "Stop"), ("restart", "Restart")]
                            .into_iter()
                            .map(|(key, label)| {
                                view! {
                                    <button
                                        type="button"
                                        class="af-btn"
                                        disabled=move || {
                                            !context.can_write_area(PeerArea::Services)
                                                || !busy.get().is_empty()
                                                || is_restarting.get()
                                                || info
                                                    .with(|v| shared_vhost(v) || v["managed_by"] == "embedded")
                                        }
                                        title=move || {
                                            if let Some(reason) = context.area_block_reason(PeerArea::Services, true) {
                                                reason
                                            } else {
                                                tt(context,
                                                    if info.with(shared_vhost) {
                                                        "Shared gateway: use the Apache service controls"
                                                    } else if info.with(|v| v["managed_by"] == "embedded") {
                                                        "Runs inside the API process"
                                                    } else {
                                                        "Control service"
                                                    }
                                                )
                                            }
                                        }
                                        on:click=move |_| {
                                            if !context.can_write_area(PeerArea::Services) {
                                                return;
                                            }
                                            if key == "stop" || info.with_untracked(is_failed_install) {
                                                confirm_action.set(Some(key));
                                                confirm_open.set(true);
                                            } else {
                                                action(key);
                                            }
                                        }
                                    >
                                        {move || tt(context, label)}
                                    </button>
                                }
                            })
                            .collect_view()}
                        <Show when=move || info.with(external_access_target).is_some()>
                            <button
                                type="button"
                                class="af-btn"
                                disabled=move || !context.can_read_area(PeerArea::Network)
                                title=move || {
                                    context
                                        .area_block_reason(PeerArea::Network, false)
                                        .unwrap_or_else(|| {
                                            let name = info.with(|v| field(v, &["name", "slug", "id"]));
                                            tt_with(context, "Configure external access for {name}", &[("name", &name)])
                                        })
                                }
                                on:click=move |_| {
                                    if !context.can_read_area(PeerArea::Network) {
                                        return;
                                    }
                                    if let Some(target) = info.with_untracked(external_access_target) {
                                        context.navigate_to_subtab(TabId::Network, target);
                                    }
                                }
                            >
                                {move || tt(context, "External access")}
                            </button>
                        </Show>
                        <Show when=move || info.with(|v| !core_service(v) && !field(v, &["id"]).is_empty())>
                            <button
                                type="button"
                                class="af-btn"
                                disabled=move || {
                                    !context.can_write_area(PeerArea::Marketplace)
                                        || checking_units.with(|set| set.contains(&info.with(|v| field(v, &["id"]))))
                                }
                                title=move || {
                                    context
                                        .area_block_reason(PeerArea::Marketplace, true)
                                        .unwrap_or_default()
                                }
                                on:click=trigger_check_update
                            >
                                {move || {
                                    let pid = info.with(|v| field(v, &["id"]));
                                    if checking_units.with(|set| set.contains(&pid)) {
                                        tt(context, "Checking…")
                                    } else {
                                        tt(context, "Check update")
                                    }
                                }}
                            </button>
                        </Show>
                    </ActionMenu>
                </Show>
            </div>
            <Show when=move || context.is_admin()>
                <ConfirmDialog
                    open=confirm_open
                    title=Signal::derive(move || {
                        let name = info.with(|v| field(v, &["name", "slug", "id"]));
                        match confirm_action.get() {
                            Some("stop") => tt_with(context, "Stop {name}?", &[("name", &name)]),
                            Some("start") => tt_with(
                                context,
                                "Start {name} after failed install?",
                                &[("name", &name)],
                            ),
                            _ => tt_with(
                                context,
                                "Restart {name} after failed install?",
                                &[("name", &name)],
                            ),
                        }
                    })
                    message=Signal::derive(move || match confirm_action.get() {
                        Some("stop") => tt(
                            context,
                            "Stopping this service interrupts active connections until started again.",
                        ),
                        _ => tt(
                            context,
                            "The previous install failed and recovery state is unconfirmed. Review installation logs before continuing.",
                        ),
                    })
                    on_confirm=on_confirm_control
                />
                <Show when=move || info.with(|v| v["enabled"].is_boolean())>
                    <p
                        class="text-xs text-slate-500"
                        title=move || tt(
                            context,
                            "The service API supports start, stop, and restart. Boot policy is managed on the host.",
                        )
                    >
                        {move || {
                            info.with(|v| tt(context,
                                if v["enabled"] == true {
                                    "Enabled at boot"
                                } else {
                                    "Disabled at boot"
                                }
                            ))
                        }}
                    </p>
                </Show>
                <ServiceCredentials info />
            </Show>
        </article>
    }
}

#[component]
fn ServiceCredentials(info: Signal<Value>) -> impl IntoView {
    let context = app();
    let reveal = RwSignal::new(false);
    let credentials = Signal::derive(move || {
        if !context.is_admin() {
            return Vec::new();
        }
        info.with(|v| {
            [
                (
                    "API key",
                    v.get("api_key").or_else(|| v["credentials"].get("api_key")),
                ),
                (
                    "Username",
                    v.get("username")
                        .or_else(|| v["credentials"].get("username")),
                ),
                (
                    "Password",
                    v.get("password")
                        .or_else(|| v["credentials"].get("password")),
                ),
            ]
            .into_iter()
            .filter_map(|(label, value)| {
                value
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| (label.to_string(), s.to_string()))
            })
            .collect::<Vec<_>>()
        })
    });
    Effect::new(move |_| {
        if !context.is_admin() {
            reveal.set(false);
        }
    });
    view! {
        <Show when=move || context.is_admin() && !credentials.with(Vec::is_empty)>
            <div class="space-y-2">
                <button
                    type="button"
                    class="af-btn text-xs py-1 -ml-px"
                    aria-pressed=move || reveal.get().to_string()
                    on:click=move |_| {
                        if context.is_admin() {
                            reveal.update(|v| *v = !*v);
                        }
                    }
                >
                    {move || tt(
                        context,
                        if reveal.get() { "Hide credentials" } else { "Reveal credentials" },
                    )}
                </button>
                {move || {
                    credentials
                        .get()
                        .into_iter()
                        .map(|(label, value)| {
                            let shown = value.clone();
                            view! {
                                <div class="flex flex-wrap gap-2 items-center min-w-0">
                                    <span class="text-xs text-slate-500">
                                        {move || tt(context, &label)}
                                    </span>
                                    <code class="text-xs text-slate-300 break-all">
                                        {move || {
                                            if context.is_admin() && reveal.get() {
                                                shown.clone()
                                            } else {
                                                "••••••••".into()
                                            }
                                        }}
                                    </code>
                                    <button
                                        type="button"
                                        class="af-btn text-xs px-2 py-1"
                                        on:click=move |_| {
                                            if !context.is_admin() {
                                                return;
                                            }
                                            let value = value.clone();
                                            spawn_local(async move {
                                                match copy_text(&value).await {
                                                    Ok(()) => {
                                                        context.toast(tt(context, "Credential copied"), false)
                                                    }
                                                    Err(e) => context.toast(tt(context, &e), true),
                                                }
                                            });
                                        }
                                    >
                                        {move || tt(context, "Copy")}
                                    </button>
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
        </Show>
    }
}
