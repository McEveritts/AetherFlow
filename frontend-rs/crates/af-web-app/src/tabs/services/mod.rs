//! Service inventory and guarded administrator controls.
mod card;
mod helpers;
mod launch;
mod logs;
mod outline;
mod restart;
mod service_credentials;

pub(in crate::tabs) use self::card::ReleaseVersion;
use self::card::ServiceCard;
#[cfg(test)]
pub(crate) use self::helpers::launch_url_with_host;
use self::helpers::*;
pub(crate) use self::helpers::{
    external_access_target, launch_url_for_server, mediaflow_launch_url_for_server,
};
pub(crate) use self::launch::launch_app;
pub(crate) use self::logs::ServiceLogsModal;
pub(crate) use self::outline::OutlineManagerAccess;
use self::restart::{CoreRestartNotice, CoreRestartPhase, CoreRestartTracker};
use crate::state::{app, run_resource_read, ApiResource, PeerArea, ResourceReads, TabId};
use crate::tabs::l10n::{tt, tt_with, SearchInput};
use af_web_core::api::ApiClient;
use af_web_ui::{use_worker_rows, Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FilterCounts {
    all: usize,
    running: usize,
    stopped: usize,
    attention: usize,
    core: usize,
    updates: usize,
}

/// The status filter buttons, in display order: `(filter key, label key)`.
const STATUS_FILTERS: [(&str, &str); 6] = [
    ("all", "Common.all"),
    ("running", "Common.running"),
    ("stopped", "Common.stopped"),
    ("attention", "Services.attentionFailed"),
    ("core", "Services.core"),
    ("updates", "Services.updates"),
];

/// Whether `row` belongs under the status filter `key`. The one predicate behind both
/// the filtered list and the count on each filter button; unknown keys match every row.
fn status_filter_matches(key: &str, row: &Value) -> bool {
    match key {
        "core" => core_service(row),
        "attention" => attention(row),
        "running" => running(row),
        "stopped" => !running(row) && !attention(row),
        "updates" => has_available_update(row),
        _ => true,
    }
}

impl FilterCounts {
    fn from_rows(rows: &[Value]) -> Self {
        let count = |key: &str| {
            rows.iter()
                .filter(|row| status_filter_matches(key, row))
                .count()
        };
        Self {
            all: count("all"),
            running: count("running"),
            stopped: count("stopped"),
            attention: count("attention"),
            core: count("core"),
            updates: count("updates"),
        }
    }

    fn count_for(&self, key: &str) -> usize {
        match key {
            "running" => self.running,
            "stopped" => self.stopped,
            "attention" => self.attention,
            "core" => self.core,
            "updates" => self.updates,
            _ => self.all,
        }
    }
}

fn filter_count_tone(key: &str, count: usize) -> Option<&'static str> {
    if count == 0 {
        return None;
    }
    match key {
        "updates" => Some("warn"),
        "attention" => Some("bad"),
        _ => None,
    }
}

fn restart_callout_is_error_only(has_receipts: bool, notice: Option<&CoreRestartNotice>) -> bool {
    !has_receipts && notice.is_some_and(|notice| notice.is_error)
}

/// Stands in for `{receipt}` while the receipt line is formatted, so the job unit is
/// found by position in the template, whatever the locale's word order or the label.
const RECEIPT_SENTINEL: char = '\u{1}';

/// Splits a receipt line formatted with [`RECEIPT_SENTINEL`] in place of `{receipt}`
/// into `(before, job_unit, after)`, so the unit can render in monospace. The three
/// parts concatenate to the line formatted with the real unit. A template without
/// `{receipt}` yields the whole line and two empty parts.
fn split_receipt_line(formatted: &str, job_unit: &str) -> (String, String, String) {
    match formatted.split_once(RECEIPT_SENTINEL) {
        Some((before, after)) => (
            before.to_string(),
            job_unit.to_string(),
            after.replace(RECEIPT_SENTINEL, job_unit),
        ),
        None => (formatted.to_string(), String::new(), String::new()),
    }
}

fn use_services_inventory() -> (ApiResource, RwSignal<u64>) {
    let context = app();
    let resource = ApiResource {
        data: RwSignal::new(Value::Null),
        loading: RwSignal::new(false),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let loaded_epoch = RwSignal::new(0u64);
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
                        loaded_epoch.update(|n| *n = n.wrapping_add(1));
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
    (resource, loaded_epoch)
}

#[component]
pub fn ServicesTab() -> impl IntoView {
    let context = app();
    let (inventory, inventory_loaded_epoch) = use_services_inventory();
    let inventory_loaded_epoch: Signal<u64> = inventory_loaded_epoch.into();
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
    let rows: Signal<Vec<Value>> = Memo::new(move |_| context.services.with(service_rows)).into();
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
            .filter(|v| status_filter_matches(&status, v))
            .collect::<Vec<_>>()
    });
    let inventory_available = move || {
        context.can_read_area(PeerArea::Services)
            && inventory.error.with(Option::is_none)
            && !context.services.with(Value::is_null)
    };
    let counts = Memo::new(move |_| rows.with(|list| FilterCounts::from_rows(list)));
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
        <section
            class="af-page af-services"
            data-ui="v2"
            aria-busy=move || inventory.loading.get().to_string()
        >
            <header class="af-svc-intro">
                <div class="af-svc-intro-copy">
                    <h2 class="af-svc-title">
                        {move || tt(context, "Tabs.servicesHeading")}
                    </h2>
                    <p class="af-svc-lede">
                        {move || tt(context, "Services.subtitle")}
                    </p>
                </div>
                <div class="af-svc-intro-actions">
                    <Show when=move || context.is_admin() && inventory_available() && !rows.with(Vec::is_empty)>
                        <button
                            type="button"
                            class="af-v2-btn af-svc-intro-btn"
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
                            <Icon name=IconName::CircleArrowUp />
                            <span>
                                {move || {
                                    if checking_updates.get() {
                                        tt(context, "Marketplace.checkingUpdates")
                                    } else {
                                        tt(context, "Marketplace.checkUpdates")
                                    }
                                }}
                            </span>
                        </button>
                    </Show>
                    <Show when=move || inventory.error.with(Option::is_none)>
                        <button
                            type="button"
                            class="af-v2-btn af-svc-intro-btn"
                            data-variant="ghost"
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
                            <Icon name=IconName::RefreshCw />
                            <span>{move || tt(context, "Common.refresh")}</span>
                        </button>
                    </Show>
                </div>
            </header>
            <Show when=move || !context.can_read_area(PeerArea::Services)>
                <div
                    role="status"
                    class="af-v2-callout af-svc-callout-row"
                    data-tone="warn"
                >
                    <Icon name=IconName::ShieldAlert class="af-svc-callout-icon" />
                    <p class="af-svc-callout-text">
                        {move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }}
                    </p>
                </div>
            </Show>
            <Show when=move || inventory.error.get().is_some()>
                <div role="alert" class="af-v2-callout af-svc-error-callout" data-tone="bad">
                    <div class="af-svc-error-body">
                        <Icon name=IconName::CircleAlert class="af-svc-callout-icon" />
                        <span class="af-svc-callout-text">
                            {move || inventory.error.get().map(|e| tt(context, &e.message))}
                        </span>
                    </div>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        on:click=move |_| inventory.refresh()
                    >
                        {move || tt(context, "Retry")}
                    </button>
                </div>
            </Show>
            <Show when=move || inventory.loading.get() && rows.with(Vec::is_empty)>
                <div role="status" class="af-v2-panel af-v2-empty af-svc-loading">
                    <p class="af-svc-loading-text">
                        {move || tt(context, "Services.loading")}
                    </p>
                </div>
            </Show>
            <Show when=move || {
                context.is_admin()
                    && (!restarts.receipts.with(std::collections::BTreeMap::is_empty)
                        || restarts.notice.get().is_some())
            }>
                <div
                    class="af-v2-callout af-svc-restarts"
                    data-tone=move || {
                        let has_receipts =
                            !restarts.receipts.with(std::collections::BTreeMap::is_empty);
                        if restarts
                            .notice
                            .with(|notice| restart_callout_is_error_only(has_receipts, notice.as_ref()))
                        {
                            "bad"
                        } else {
                            "accent"
                        }
                    }
                >
                    <Show when=move || !restarts.receipts.with(std::collections::BTreeMap::is_empty)>
                        <div class="af-v2-callout-title af-svc-restart-title">
                            <Icon name=IconName::RotateCw />
                            <span>{move || tt(context, "Restart in progress")}</span>
                        </div>
                    </Show>
                    {move || {
                        let has_receipts =
                            !restarts.receipts.with(std::collections::BTreeMap::is_empty);
                        restarts.notice.get().map(|notice| {
                            if notice.is_error {
                                view! {
                                    <p
                                        role="alert"
                                        class="af-svc-restart-notice af-svc-restart-notice--bad"
                                    >
                                        <Icon name=IconName::CircleAlert class="af-svc-callout-icon" />
                                        <span>{notice.message}</span>
                                    </p>
                                }
                                .into_any()
                            } else if has_receipts {
                                view! {
                                    <p
                                        role="status"
                                        class="af-svc-restart-notice af-svc-restart-notice--detail"
                                    >
                                        <span>{notice.message}</span>
                                    </p>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <p
                                        role="status"
                                        class="af-svc-restart-notice af-svc-restart-notice--accent"
                                    >
                                        <Icon name=IconName::RotateCw class="af-svc-callout-icon" />
                                        <span>{notice.message}</span>
                                    </p>
                                }
                                .into_any()
                            }
                        })
                    }}
                    <Show when=move || !restarts.receipts.with(std::collections::BTreeMap::is_empty)>
                        <div class="af-svc-restart-rows">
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
                                        let formatted = tt_with(
                                            context,
                                            "{service} · Receipt: {receipt} · {phase}",
                                            &[
                                                ("service", &entry.label),
                                                ("receipt", &RECEIPT_SENTINEL.to_string()),
                                                ("phase", &tt(context, phase_key)),
                                            ],
                                        );
                                        let (before, code, after) =
                                            split_receipt_line(&formatted, &entry.job_unit);
                                        view! {
                                            <p class="af-svc-restart-line">
                                                {before}
                                                {(!code.is_empty()).then(|| {
                                                    view! { <span class="af-svc-mono">{code}</span> }
                                                })}
                                                {after}
                                            </p>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </div>
                    </Show>
                </div>
            </Show>
            <Show when=move || inventory_available() && !rows.with(Vec::is_empty)>
                <div class="af-v2-toolbar">
                    <div class="af-svc-search">
                        <SearchInput value=query placeholder="Search services" />
                    </div>
                    <div
                        role="group"
                        aria-label=move || tt(context, "Service status filters")
                        class="af-v2-seg af-svc-filters"
                    >
                        {STATUS_FILTERS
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
                                        <span>{move || tt(context, label)}</span>
                                        <span
                                            class="af-v2-count"
                                            aria-hidden="true"
                                            data-tone=move || {
                                                let count = counts.with(|c| c.count_for(key));
                                                filter_count_tone(key, count)
                                            }
                                        >
                                            {move || counts.with(|c| c.count_for(key)).to_string()}
                                        </span>
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>
            </Show>
            <Show when=move || {
                inventory_available()
                    && !rows.with(Vec::is_empty)
                    && !filtered.with(Vec::is_empty)
            }>
                <div class="af-svc-sections">
                    {[
                        ("core", "Services.corePlatform"),
                        ("running", "Services.managedApplications"),
                        ("attention", "Services.needsAttention"),
                        ("stopped", "Services.inactiveUnits"),
                    ]
                        .into_iter()
                        .map(|(key, title)| {
                            // Only the ids: each card looks its own row up from `rows`, so the
                            // section neither deep-clones the rows nor re-diffs when only data changes.
                            let group_ids = Memo::new(move |_| {
                                filtered.with(|rows| {
                                    rows.iter()
                                        .filter(|v| group(v) == key)
                                        .map(|v| field(v, &["slug", "id", "name"]))
                                        .collect::<Vec<String>>()
                                })
                            });
                            view! {
                                <Show when=move || !group_ids.with(Vec::is_empty)>
                                    <section class="af-section af-svc-section">
                                        <div class="af-v2-section-head">
                                            <h2>{move || tt(context, title)}</h2>
                                            <span class="af-v2-meta">
                                                {move || {
                                                    let count = group_ids.with(Vec::len);
                                                    let count_str = count.to_string();
                                                    if count == 1 {
                                                        tt_with(
                                                            context,
                                                            "{count} unit",
                                                            &[("count", &count_str)],
                                                        )
                                                    } else {
                                                        tt_with(
                                                            context,
                                                            "{count} units",
                                                            &[("count", &count_str)],
                                                        )
                                                    }
                                                }}
                                            </span>
                                        </div>
                                        <div class="af-svc-grid">
                                            <For
                                                each=move || group_ids.get()
                                                key=|id| id.clone()
                                                children=move |id| {
                                                    view! {
                                                        <ServiceCard
                                                            id
                                                            rows
                                                            refresh
                                                            inventory_loaded_epoch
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
                                    </section>
                                </Show>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
            <Show when=move || inventory_available() && !inventory.loading.get() && rows.with(Vec::is_empty)>
                <div class="af-v2-panel af-v2-empty af-empty af-svc-empty">
                    <span class="af-v2-empty-icon" aria-hidden="true">
                        <Icon name=IconName::Server />
                    </span>
                    <h3>{move || tt(context, "No services reported by this server")}</h3>
                </div>
            </Show>
            <Show when=move || inventory_available() && !rows.with(Vec::is_empty) && filtered.with(Vec::is_empty)>
                <div role="status" class="af-v2-panel af-v2-empty af-empty af-svc-empty">
                    <span class="af-v2-empty-icon" aria-hidden="true">
                        <Icon name=IconName::Search />
                    </span>
                    <h3>{move || tt(context, "No matching services")}</h3>
                    <p>{move || tt(context, "Try another filter or a shorter search.")}</p>
                    <button
                        type="button"
                        class="af-v2-btn af-svc-empty-action"
                        on:click=move |_| {
                            query.set(String::new());
                            status.set("all".into());
                        }
                    >
                        {move || tt(context, "Clear filters")}
                    </button>
                </div>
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filter_counts_match_filter_predicates() {
        let rows = vec![
            json!({"id": "aetherflow-api", "status": "running"}),
            json!({"id": "sonarr", "status": "running", "needs_attention": true}),
            json!({"id": "bazarr", "status": "failed"}),
            json!({"id": "grafana", "status": "running", "update_available": true}),
            json!({"id": "prowlarr", "status": "stopped"}),
            json!({"id": "radarr", "status": "running", "update_available": true, "update_error": "timeout"}),
        ];
        let counts = FilterCounts::from_rows(&rows);
        assert_eq!(counts.all, 6);
        assert_eq!(counts.running, 4);
        assert_eq!(counts.stopped, 1);
        assert_eq!(counts.attention, 2);
        assert_eq!(counts.core, 1);
        assert_eq!(counts.updates, 1);
        assert_eq!(counts.count_for("all"), 6);
        assert_eq!(counts.count_for("running"), 4);
        assert_eq!(counts.count_for("stopped"), 1);
        assert_eq!(counts.count_for("attention"), 2);
        assert_eq!(counts.count_for("core"), 1);
        assert_eq!(counts.count_for("updates"), 1);
        assert_eq!(counts.count_for("unknown"), 6);
        // The counts and the filtered list share one predicate, for every button.
        for (key, _) in STATUS_FILTERS {
            assert_eq!(
                counts.count_for(key),
                rows.iter()
                    .filter(|row| status_filter_matches(key, row))
                    .count(),
                "count for {key} must equal the rows its filter shows"
            );
        }
    }

    #[test]
    fn status_filter_matches_partitions_running_stopped_and_attention() {
        let rows = [
            json!({"id": "a", "status": "running"}),
            json!({"id": "b", "status": "running", "needs_attention": true}),
            json!({"id": "c", "status": "failed"}),
            json!({"id": "d", "status": "stopped"}),
        ];
        for row in &rows {
            assert!(status_filter_matches("all", row));
            let stopped = status_filter_matches("stopped", row);
            assert!(
                !(stopped && status_filter_matches("running", row)),
                "running and stopped are disjoint"
            );
            assert!(
                !(stopped && status_filter_matches("attention", row)),
                "attention and stopped are disjoint"
            );
            assert!(
                stopped
                    || status_filter_matches("running", row)
                    || status_filter_matches("attention", row),
                "every row is running, stopped or needs attention"
            );
        }
    }

    #[test]
    fn filter_count_tone_highlights_updates_and_attention_when_nonzero() {
        assert_eq!(filter_count_tone("updates", 0), None);
        assert_eq!(filter_count_tone("updates", 2), Some("warn"));
        assert_eq!(filter_count_tone("attention", 0), None);
        assert_eq!(filter_count_tone("attention", 1), Some("bad"));
        assert_eq!(filter_count_tone("all", 10), None);
        assert_eq!(filter_count_tone("running", 5), None);
        assert_eq!(filter_count_tone("stopped", 1), None);
        assert_eq!(filter_count_tone("core", 3), None);
    }

    #[test]
    fn split_receipt_line_isolates_job_unit_for_monospace() {
        // Formats a template the way the view does: the receipt is the sentinel.
        let fill = |template: &str, service: &str, receipt: &str, phase: &str| {
            template
                .replace("{service}", service)
                .replace("{receipt}", receipt)
                .replace("{phase}", phase)
        };
        let unit = "aetherflow-self-update-restart-7f3a";
        let sentinel = RECEIPT_SENTINEL.to_string();
        let english = "{service} · Receipt: {receipt} · {phase}";

        let formatted = fill(english, "AetherFlow API", &sentinel, "Confirming API");
        let (before, code, after) = split_receipt_line(&formatted, unit);
        assert_eq!(before, "AetherFlow API · Receipt: ");
        assert_eq!(code, unit);
        assert_eq!(after, " · Confirming API");
        assert_eq!(
            format!("{before}{code}{after}"),
            fill(english, "AetherFlow API", unit, "Confirming API")
        );

        // The label equals the unit: the monospace part is still the receipt.
        let phase = "Waiting for systemd restart job completion";
        let formatted = fill(english, unit, &sentinel, phase);
        let (b2, c2, a2) = split_receipt_line(&formatted, unit);
        assert_eq!(b2, format!("{unit} · Receipt: "));
        assert_eq!(c2, unit);
        assert_eq!(a2, format!(" · {phase}"));

        // A locale that puts the receipt before a label containing the unit
        // (the case `rfind` got wrong): the split follows the template position.
        let receipt_first = "Beleg {receipt} für {service}: {phase}";
        let label = format!("Dienst {unit}");
        let formatted = fill(receipt_first, &label, &sentinel, "läuft");
        let (b3, c3, a3) = split_receipt_line(&formatted, unit);
        assert_eq!(b3, "Beleg ");
        assert_eq!(c3, unit);
        assert_eq!(a3, format!(" für {label}: läuft"));
        assert_eq!(
            format!("{b3}{c3}{a3}"),
            fill(receipt_first, &label, unit, "läuft")
        );

        // The real formatter passes the sentinel through untouched in every locale.
        for locale in af_web_core::i18n::LOCALES {
            let formatted = af_web_core::i18n::translate_with(
                locale,
                english,
                &[
                    ("service", "Sonarr"),
                    ("receipt", &sentinel),
                    ("phase", "x"),
                ],
            );
            let (_, code, after) = split_receipt_line(&formatted, unit);
            assert_eq!(code, unit, "{locale}: {formatted:?}");
            assert!(!after.contains(RECEIPT_SENTINEL));
        }

        // A template without {receipt}: the whole line, nothing in monospace.
        let (b4, c4, a4) = split_receipt_line("fallback text", unit);
        assert_eq!(b4, "fallback text");
        assert!(c4.is_empty());
        assert!(a4.is_empty());
    }

    #[test]
    fn restart_callout_uses_bad_tone_only_for_error_without_active_receipts() {
        let err = CoreRestartNotice {
            message: "Restart failed".into(),
            is_error: true,
        };
        let ok = CoreRestartNotice {
            message: "Restart completed".into(),
            is_error: false,
        };
        assert!(restart_callout_is_error_only(false, Some(&err)));
        assert!(!restart_callout_is_error_only(true, Some(&err)));
        assert!(!restart_callout_is_error_only(false, Some(&ok)));
        assert!(!restart_callout_is_error_only(true, None));
        assert!(!restart_callout_is_error_only(false, None));
    }
}
