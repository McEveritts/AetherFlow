use super::contracts::{grid_resource, use_api_typed_when, Records, SharedRecord};
use crate::state::{
    app, json_rows, json_rows_ref, use_api_when, ApiResource, AppContext, PeerArea,
};
use crate::tabs::l10n::{fmt_label, tt, tt_with};
use crate::tabs::l10n::{ActionMenu, Badge, Drawer, Modal, SearchInput, TabPanel, TabsBar};
use af_web_core::{
    api::ApiClient,
    models::{MarketplaceApp, MarketplaceJobOutcome, PackageLifecycleRecord},
};
use af_web_ui::{use_worker_rows, Icon, IconName, TabCount};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::{json, Value};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;

mod catalog;
use catalog::*;
mod operations;
use operations::*;
mod sandbox;
use sandbox::*;

#[component]
pub fn MarketplaceTab() -> impl IntoView {
    let context = app();
    let can_read_marketplace = Signal::derive(move || context.can_read_area(PeerArea::Marketplace));
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let catalog = grid_resource(use_api_typed_when::<Records<SharedRecord<MarketplaceApp>>>(
        can_read_marketplace,
        Signal::derive(move || {
            context.marketplace_revision.track();
            "/api/v1/public/marketplace".to_string()
        }),
    ));
    let plugins = use_api_when(
        can_read_services,
        Signal::derive(move || {
            context.marketplace_revision.track();
            "/api/v1/auth/plugins".to_string()
        }),
    );
    let ops = MarketplaceOps {
        context,
        catalog,
        jobs: RwSignal::new(BTreeMap::new()),
        submitting: RwSignal::new(BTreeSet::new()),
        checking: RwSignal::new(BTreeSet::new()),
        ticket: RwSignal::new(0),
        write_epoch: RwSignal::new(0),
        poll_epoch: RwSignal::new(0),
        polling: RwSignal::new(false),
        deployment: RwSignal::new(None),
        drawer: RwSignal::new(false),
    };
    let query = RwSignal::new(String::new());
    let category = RwSignal::new("All".to_string());
    let active = RwSignal::new("catalog".to_string());
    let rows: Signal<Vec<Value>> = Memo::new(move |_| {
        let mut rows = catalog
            .data
            .with(json_rows)
            .into_iter()
            .map(catalog_row)
            .collect::<Vec<_>>();
        rows.sort_by_key(|v| field(v, &["name", "id"]).to_lowercase());
        rows
    })
    .into();
    let matches = use_worker_rows(
        rows,
        query.into(),
        vec![
            "name".into(),
            "id".into(),
            "desc".into(),
            "description".into(),
            "category".into(),
        ],
    );
    let filtered = Memo::new(move |_| {
        let category = category.get();
        let active = active.get();
        matches
            .get()
            .into_iter()
            .filter(|v| category == "All" || domain(v) == category)
            .filter(|v| catalog_tab_matches(&active, v))
            .collect::<Vec<_>>()
    });
    let pending = RwSignal::new(None::<(Value, String)>);
    let confirm = RwSignal::new(false);
    let purge_data = RwSignal::new(false);
    let purge_confirmation = RwSignal::new(String::new());
    Effect::new(move |_| {
        if !confirm.get() {
            purge_data.set(false);
            purge_confirmation.set(String::new());
        }
    });
    Effect::new(move |_| {
        let rows = rows.get();
        ops.jobs.update(|jobs| {
            for row in rows {
                let id = field(&row, &["id"]);
                let status = field(&row, &["status"]);
                if id.is_empty() {
                    continue;
                }
                if matches!(
                    status.as_str(),
                    "installing" | "updating" | "uninstalling" | "reinstalling"
                ) && jobs.get(&id).is_none_or(|job| {
                    !job.active
                        && !field(&row, &["job_id"]).is_empty()
                        && field(&row, &["job_id"]) != job.job_id
                }) {
                    let action = match status.as_str() {
                        "updating" => "update",
                        "uninstalling" => "uninstall",
                        "reinstalling" => "reinstall",
                        _ => "install",
                    };
                    let mut job = PackageJob::new(action, 0, &row);
                    job.accepted = true;
                    job.observed = true;
                    job.job_id = field(&row, &["job_id"]);
                    job.started_at = field(&row, &["started_at"]);
                    job.status = status.clone();
                    job.progress = row["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0);
                    job.push_log(field(&row, &["log_line"]));
                    jobs.insert(id.clone(), job);
                }
                if let Some(job) = jobs.get_mut(&id).filter(|j| j.active && j.accepted) {
                    let last = &row["last_job"];
                    // Only a matching immutable receipt can resolve an active local operation.
                    if (!job.job_id.is_empty() && field(last, &["job_id"]) == job.job_id)
                        || (job.job_id.is_empty()
                            && !job.started_at.is_empty()
                            && field(last, &["started_at"]) == job.started_at)
                    {
                        job.observe(last);
                    }
                    if lifecycle(&status) && status != "running" {
                        job.observed = true;
                    }
                    // Older servers can omit job identities. A changed, authenticated
                    // inventory can still confirm a first install or data-preserving removal.
                    // Repair/update always require their operation's terminal receipt.
                    if job.active
                        && job.job_id.is_empty()
                        && job.started_at.is_empty()
                        && row["inventory_authenticated"] != false
                        && row["inventory_known"] != false
                        && ((job.action == "install"
                            && !job.was_installed
                            && status == "installed")
                            || (job.action == "uninstall"
                                && job.was_installed
                                && status == "not_installed"))
                    {
                        job.active = false;
                        job.status = "completed".into();
                        job.progress = 100.0;
                        job.error = None;
                        job.push_log(
                            "Operation result confirmed by refreshed package inventory.".into(),
                        );
                    }
                }
            }
        });
    });
    let interval = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        2000,
        move || {
            if !context.can_read_area_untracked(PeerArea::Marketplace) {
                return;
            }
            ops.poll();
            if ops
                .jobs
                .with_untracked(|jobs| jobs.values().any(|j| j.active && j.accepted))
                && !catalog.loading.get_untracked()
            {
                catalog.refresh();
            }
        },
    )));
    on_cleanup(move || interval.set_value(None));
    let confirm_captured = crate::tabs::l10n::guard_modal_server_switch(confirm);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Marketplace);
        ops.write_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
        ops.poll_epoch
            .update(|epoch| *epoch = epoch.wrapping_add(1));
        ops.polling.set(false);
        ops.ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        ops.jobs.set(BTreeMap::new());
        ops.submitting.set(BTreeSet::new());
        ops.checking.set(BTreeSet::new());
        ops.deployment.set(None);
        ops.drawer.set(false);
        pending.set(None);
        confirm.set(false);
        purge_data.set(false);
        purge_confirmation.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Marketplace) {
            ops.write_epoch
                .update(|epoch| *epoch = epoch.wrapping_add(1));
            ops.ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            ops.submitting.set(BTreeSet::new());
            ops.checking.set(BTreeSet::new());
            ops.jobs.update(|jobs| {
                jobs.retain(|_, job| job.accepted);
            });
            pending.set(None);
            confirm.set(false);
            purge_data.set(false);
            purge_confirmation.set(String::new());
        }
    });
    let tab_counts = Memo::new(move |_| {
        let include_catalog = catalog_counts_available(
            can_read_marketplace.get(),
            catalog.loading.get(),
            catalog.error.with(Option::is_some),
            catalog.data.with(Value::is_null),
            rows.with(Vec::is_empty),
        );
        let include_plugins = can_read_services.get() && plugins.error.with(Option::is_none);
        rows.with(|rows| {
            plugins.data.with(|plugins_data| {
                marketplace_tab_counts(rows, plugins_data, include_catalog, include_plugins)
            })
        })
    });
    // The toolbar always renders; its controls are live, and its "{n} matching"
    // summary shows, only while the counts are real.
    let toolbar_live = move || {
        catalog_counts_available(
            can_read_marketplace.get(),
            catalog.loading.get(),
            catalog.error.with(Option::is_some),
            catalog.data.with(Value::is_null),
            rows.with(Vec::is_empty),
        )
    };
    let filters_active = move || !query.with(String::is_empty) || category.get() != "All";
    // Once rows are present, the panel depends only on the filtered list, so a
    // background refetch (a job, a catalog update, package progress) never
    // swaps the focused "Clear filters" for the toolbar copy.
    let show_no_match = move || {
        no_match_visible(
            can_read_marketplace.get(),
            catalog.loading.get(),
            catalog.error.with(Option::is_some),
            rows.with(Vec::is_empty),
            filtered.with(Vec::is_empty),
        )
    };
    let clear_filters = move |_| {
        query.set(String::new());
        category.set("All".into());
    };
    view! {
        <section class="af-page af-marketplace" data-ui="v2">
            <header class="af-mkt-intro">
                <div class="af-mkt-intro-copy">
                    <p class="af-mkt-eyebrow">
                        {move || tt(context, "Marketplace.discover")}
                    </p>
                    <h2 class="af-mkt-title">
                        {move || tt(context, "AetherMarketplace")}
                    </h2>
                    <p class="af-mkt-lede">
                        {move || tt(context, "Tabs.marketplaceSubtitle")}
                    </p>
                </div>
                <Show when=move || active.get() != "plugins">
                    <div class="af-mkt-intro-actions">
                        <Show when=move || context.is_admin()>
                            <button
                                type="button"
                                class="af-v2-btn"
                                disabled=move || {
                                    ops.checking.with(|set| set.contains(""))
                                        || !context.can_write_area(crate::state::PeerArea::Marketplace)
                                }
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Marketplace, true)
                                        .unwrap_or_default()
                                }
                                on:click=move |_| ops.check_updates(None)
                            >
                                <Icon name=IconName::CircleArrowUp />
                                {move || {
                                    if ops.checking.with(|set| set.contains("")) {
                                        tt(context, "Marketplace.checkingUpdates")
                                    } else {
                                        tt(context, "Marketplace.checkUpdates")
                                    }
                                }}
                            </button>
                        </Show>
                        <button
                            type="button"
                            class="af-v2-btn"
                            data-variant="ghost"
                            disabled=move || {
                                catalog.loading.get() || !can_read_marketplace.get()
                            }
                            title=move || {
                                if !can_read_marketplace.get() {
                                    context
                                        .area_block_reason(PeerArea::Marketplace, false)
                                        .unwrap_or_default()
                                } else {
                                    String::new()
                                }
                            }
                            on:click=move |_| {
                                if context.can_read_area_untracked(PeerArea::Marketplace) {
                                    catalog.refresh();
                                }
                            }
                            aria-label=move || tt(context, "Refresh catalog")
                        >
                            <Icon name=IconName::RefreshCw />
                            {move || tt(context, "Common.refresh")}
                        </button>
                    </div>
                </Show>
            </header>
            <TabsBar
                id_prefix="marketplace"
                active
                tabs=Signal::derive(move || vec![
                    ("catalog".into(), tt(context, "Application catalog")),
                    ("installed".into(), tt(context, "Marketplace.installed")),
                    ("updates".into(), tt(context, "Marketplace.updatesAvailable")),
                    ("plugins".into(), tt(context, "Marketplace.installedPlugins")),
                ])
                counts=tab_counts
            />
            <TabPanel id_prefix="marketplace" id=Signal::derive(move || active.get())>
                <Show when=move || active.get() == "plugins">
                    <PluginCatalog resource=plugins />
                </Show>
                <Show when=move || active.get() != "plugins">
                    <div class="af-mkt-body">
                        <Show when=move || !can_read_marketplace.get()>
                            <div
                                role="status"
                                class="af-v2-callout"
                                data-tone="warn"
                            >
                                <div class="af-mkt-callout-row">
                                    <Icon name=IconName::ShieldAlert class="af-mkt-callout-icon" />
                                    <span>
                                        {move || {
                                            context
                                                .area_block_reason(PeerArea::Marketplace, false)
                                                .unwrap_or_default()
                                        }}
                                    </span>
                                </div>
                            </div>
                        </Show>
                        <Show when=move || {
                            !context.is_admin()
                                || rows.with(|rows| rows.iter().any(|p| p["inventory_authenticated"] == false))
                        }>
                            <div
                                role="status"
                                class="af-v2-callout"
                                data-tone="accent"
                            >
                                <div class="af-mkt-callout-row">
                                    <Icon name=IconName::Info class="af-mkt-callout-icon" />
                                    <span>
                                        {move || tt(
                                            context,
                                            "Application inventory is read-only unless authenticated administrator inventory is available. Install and remove controls are hidden for public inventory or accounts without administrator access.",
                                        )}
                                    </span>
                                </div>
                            </div>
                        </Show>
                        // Every blocked or notice state explains itself above the
                        // toolbar it disables; only the loading panel sits below.
                        <Show when=move || catalog.error.get().is_some()>
                            <div
                                role="alert"
                                class="af-v2-callout af-mkt-error-callout"
                                data-tone="bad"
                            >
                                <span class="af-mkt-error-text">
                                    <Icon name=IconName::CircleAlert class="af-mkt-callout-icon" />
                                    <span>{move || catalog.error.get().map(|e| tt(context, &e.message))}</span>
                                </span>
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    on:click=move |_| catalog.refresh()
                                >
                                    {move || tt(context, "Retry")}
                                </button>
                            </div>
                        </Show>
                        // A disabled fieldset disables the search box and the select
                        // together, without a prop on the shared SearchInput.
                        <fieldset
                            class="af-v2-toolbar af-mkt-toolbar"
                            aria-label=move || tt(context, "Catalog filters")
                            disabled=move || !toolbar_live()
                        >
                            <SearchInput value=query placeholder="Search applications" />
                            <label class="af-v2-select--inline af-mkt-category">
                                <span class="af-v2-select-label">{move || tt(context, "Category")}</span>
                                <select
                                    prop:value=move || category.get()
                                    on:change=move |event| category.set(event_target_value(&event))
                                >
                                    {[
                                        ("All", "All categories"),
                                        ("Media & IPTV", "Marketplace.categoryMedia"),
                                        ("Arr Stack", "Marketplace.categoryArr"),
                                        ("Download Clients", "Marketplace.categoryDownloads"),
                                        ("Cloud & Storage", "Marketplace.categoryCloud"),
                                        ("Network & VPN", "Marketplace.categoryNetwork"),
                                        ("Monitoring & Security", "Marketplace.categoryMonitoring"),
                                        ("Productivity & Desktop", "Marketplace.categoryProductivity"),
                                    ].into_iter().map(|(value, label)| view! {
                                        <option value=value selected=move || category.get() == value>{move || tt(context, label)}</option>
                                    }).collect_view()}
                                </select>
                            </label>
                            // While nothing matches, "Clear filters" moves into the
                            // no-match panel, so the page never shows two.
                            <Show when=move || toolbar_live() && filters_active() && !show_no_match()>
                                <button
                                    type="button"
                                    class="af-v2-btn"
                                    data-variant="ghost"
                                    on:click=clear_filters
                                >
                                    {move || tt(context, "Clear filters")}
                                </button>
                            </Show>
                            <Show when=toolbar_live>
                                <p class="af-v2-toolbar-end af-mkt-summary">
                                    {move || {
                                        tt_with(
                                            context,
                                            "Marketplace.matchingSummary",
                                            &[("matching", &filtered.with(Vec::len).to_string()), ("total", &rows.with(Vec::len).to_string())],
                                        )
                                    }}
                                </p>
                            </Show>
                        </fieldset>
                        <Show when=move || catalog.loading.get() && rows.with(Vec::is_empty)>
                            <div role="status" class="af-v2-panel af-v2-empty af-mkt-loading-panel">
                                <p class="af-mkt-loading">
                                    {move || tt(context, "Loading application catalog…")}
                                </p>
                            </div>
                        </Show>
                        <div
                            class="af-mkt-grid"
                            class=("hidden", move || filtered.with(Vec::is_empty))
                        >
                            <For
                                each=move || filtered.get()
                                key=|v| field(v, &["id"])
                                children=move |package| {
                                    let id = field(&package, &["id"]);
                                    view! { <PackageCard id rows ops pending confirm /> }
                                }
                            />
                        </div>
                        <Show when=show_no_match>
                            <div role="status" class="af-v2-panel af-v2-empty af-mkt-empty-panel">
                                <span class="af-v2-empty-icon" aria-hidden="true">
                                    <Icon name=IconName::Search />
                                </span>
                                <h3>{move || tt(context, "No matching applications")}</h3>
                                <p>{move || tt(context, "Try another category or a shorter search.")}</p>
                                <Show when=filters_active>
                                    <button
                                        type="button"
                                        class="af-v2-btn af-mkt-empty-action"
                                        on:click=clear_filters
                                    >
                                        {move || tt(context, "Clear filters")}
                                    </button>
                                </Show>
                            </div>
                        </Show>
                    </div>
                </Show>
            </TabPanel>
            <Show when=move || {
                pending.with(Option::is_some)
            }>
                {move || {
                    pending
                        .get()
                        .map(|(package, action)| {
                            let name = field(&package, &["name", "id"]);
                            let title = match action.as_str() {
                                "uninstall" => tt_with(context, "Uninstall {name}", &[("name", &(name).to_string())]),
                                "purge" => tt_with(context, "Purge retained data for {name}", &[("name", &(name).to_string())]),
                                "reinstall" => tt_with(context, "Repair {name}", &[("name", &(name).to_string())]),
                                _ => tt_with(context, "Install {name}", &[("name", &(name).to_string())]),
                            };
                            let requirements = package["config_schema"]["required"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ");
                            let message = match action.as_str() {
                                "uninstall" => tt(context, "Remove the application and keep its data, configuration, secrets, and allocated port for a later reinstall."),
                                "purge" => tt(context, "Permanently delete retained AetherFlow-managed data, configuration, secrets, and allocated port for this uninstalled application. This cannot be undone."),
                                "reinstall" => tt(context, "Reapply the installer using the existing configuration and data. The application may restart."),
                                _ => {
                                    let details = if requirements.is_empty() {
                                        tt(context, "Review this package's configuration before continuing.")
                                    } else {
                                        tt_with(context, "Required settings: {requirements}.", &[("requirements", &requirements)])
                                    };
                                    tt_with(context, "Install {name} using the host's configured installer settings. {details}", &[("name", &name), ("details", &details)])
                                }
                            };
                            let action = if action == "uninstall" {
                                "uninstall"
                            } else if action == "purge" {
                                "purge"
                            } else if action == "reinstall" {
                                "reinstall"
                            } else {
                                "install"
                            };
                            // Removing an application or its data is the one destructive
                            // confirmation; installing and repairing are ordinary main actions.
                            let destructive = matches!(action, "uninstall" | "purge");
                            let package_id = StoredValue::new(field(&package, &["id"]));
                            let package_snapshot = StoredValue::new(package);
                            let live_package = move || {
                                let id = package_id.get_value();
                                rows.with(|rows| {
                                    rows.iter()
                                        .find(|v| v["id"] == id)
                                        .cloned()
                                        .unwrap_or_else(|| package_snapshot.get_value())
                                })
                            };
                            let live_package_untracked = move || {
                                let id = package_id.get_value();
                                rows.with_untracked(|rows| {
                                    rows.iter()
                                        .find(|v| v["id"] == id)
                                        .cloned()
                                        .unwrap_or_else(|| package_snapshot.get_value())
                                })
                            };
                            let confirm_blocked = move || {
                                let id = package_id.get_value();
                                let busy_now = ops.submitting.with(|set| set.contains(&id))
                                    || ops.jobs.with(|jobs| jobs.get(&id).is_some_and(|job| job.active));
                                !context.is_admin()
                                    || !context.can_write_area(crate::state::PeerArea::Marketplace)
                                    || busy_now
                                    || (action == "purge" && !can_purge_retained_data(&live_package()))
                                    || !purge_confirmed(
                                        &id,
                                        requires_purge_confirmation(action, purge_data.get()),
                                        &purge_confirmation.get(),
                                    )
                            };
                            let modal_title = Signal::derive(move || {
                                let server_name = confirm_captured
                                    .get()
                                    .and_then(|c| c.server_name)
                                    .or_else(|| context.active_server_name());
                                crate::tabs::l10n::confirm_dialog_title(
                                    context,
                                    &title,
                                    server_name.as_deref(),
                                )
                            });
                            view! {
                                <Modal open=confirm title=modal_title>
                                    <div class="af-mkt-confirm-body">
                                        {move || {
                                            confirm_captured
                                                .get()
                                                .and_then(|c| c.server_name)
                                                .or_else(|| context.active_server_name())
                                                .map(|server_name| {
                                                    view! {
                                                        <div
                                                            data-testid="confirm-target-server"
                                                            class="af-v2-callout"
                                                            data-tone="warn"
                                                        >
                                                            <div class="af-v2-callout-title">
                                                                <Icon name=IconName::Server />
                                                                <span>
                                                                    {tt_with(
                                                                        context,
                                                                        "PeerSwitch.confirmTargetServer",
                                                                        &[("server", &server_name)],
                                                                    )}
                                                                </span>
                                                            </div>
                                                        </div>
                                                    }
                                                })
                                        }}
                                        <p class="af-mkt-confirm-msg">
                                            {move || {
                                                if action == "uninstall" && purge_data.get() {
                                                    tt(context, "Remove the application and permanently delete its data, configuration, secrets, and allocated port. This cannot be undone.")
                                                } else {
                                                    message.clone()
                                                }
                                            }}
                                        </p>
                                        <Show when=move || action == "uninstall">
                                            <label class="af-v2-check">
                                                <input
                                                    type="checkbox"
                                                    prop:checked=move || purge_data.get()
                                                    on:change=move |event| {
                                                        purge_data.set(event_target_checked(&event));
                                                        purge_confirmation.set(String::new());
                                                    }
                                                />
                                                <span>
                                                    {move || tt(context, "Permanently purge application data (?purge=true)")}
                                                </span>
                                            </label>
                                        </Show>
                                        <Show when=move || requires_purge_confirmation(action, purge_data.get())>
                                            <label class="af-v2-field">
                                                <span class="af-mkt-field-cap">
                                                    {move || {
                                                        let id = package_id.get_value();
                                                        let template = tt(context, "Type {id} to confirm permanent deletion");
                                                        if let Some((before, after)) = split_template_placeholder(&template, "{id}") {
                                                            view! {
                                                                <>
                                                                    {before.to_string()}
                                                                    <code>{id}</code>
                                                                    {after.to_string()}
                                                                </>
                                                            }
                                                            .into_any()
                                                        } else {
                                                            tt_with(
                                                                context,
                                                                "Type {id} to confirm permanent deletion",
                                                                &[("id", &id)],
                                                            )
                                                            .into_any()
                                                        }
                                                    }}
                                                </span>
                                                <input
                                                    type="text"
                                                    class="af-v2-input af-v2-input--mono"
                                                    autocomplete="off"
                                                    spellcheck="false"
                                                    aria-label=move || tt(
                                                        context,
                                                        "Package ID to confirm data purge",
                                                    )
                                                    prop:value=move || purge_confirmation.get()
                                                    on:input=move |event| {
                                                        purge_confirmation.set(event_target_value(&event))
                                                    }
                                                />
                                            </label>
                                        </Show>
                                        <div class="af-actions af-actions-end af-v2-modal-foot">
                                            <button
                                                type="button"
                                                class="af-v2-btn"
                                                data-variant="ghost"
                                                on:click=move |_| confirm.set(false)
                                            >
                                                {move || tt(context, "Cancel")}
                                            </button>
                                            // A destructive confirm keeps its danger tone while it is
                                            // disabled: the shared dialog skin dims it, so it never reads
                                            // as a second Cancel. data-confirm marks it once the
                                            // confirmation can be sent.
                                            <button
                                                type="button"
                                                class=if destructive { "af-v2-btn" } else { "af-v2-btn-primary" }
                                                data-tone=destructive.then_some("danger")
                                                data-confirm=move || {
                                                    (destructive && !confirm_blocked()).then_some("true")
                                                }
                                                disabled=confirm_blocked
                                                on:click=move |_| {
                                                    let valid = confirm_captured
                                                        .get_untracked()
                                                        .is_some_and(|saved| saved.still_matches(context));
                                                    if !valid {
                                                        confirm.set(false);
                                                        context.toast("PeerSwitch.staleConfirmBlocked", true);
                                                        return;
                                                    }
                                                    let id = package_id.get_value();
                                                    let purge = requires_purge_confirmation(
                                                        action,
                                                        purge_data.get_untracked(),
                                                    );
                                                    let current = live_package_untracked();
                                                    if (action == "purge" && !can_purge_retained_data(&current))
                                                        || !purge_confirmed(
                                                            &id,
                                                            purge,
                                                            &purge_confirmation.get_untracked(),
                                                        )
                                                    {
                                                        return;
                                                    }
                                                    let api_action = if action == "purge" {
                                                        "uninstall"
                                                    } else {
                                                        action
                                                    };
                                                    confirm.set(false);
                                                    purge_data.set(false);
                                                    purge_confirmation.set(String::new());
                                                    ops.start_with_purge(current, api_action, purge);
                                                }
                                            >
                                                {move || tt(context, "Confirm")}
                                            </button>
                                        </div>
                                    </div>
                                </Modal>
                            }
                        })
                }}
            </Show>
            <Drawer open=ops.drawer title="Deployment Status">
                <DeploymentStatus ops />
            </Drawer>
        </section>
    }
}

fn split_template_placeholder<'a>(
    template: &'a str,
    placeholder: &str,
) -> Option<(&'a str, &'a str)> {
    template.split_once(placeholder)
}

/// The catalog counts are real once the reader may see the catalog and it has
/// rows, or it has settled without error. Stale rows kept through a failed or
/// in-flight refetch still count, so one failed 2s poll does not shift the tab
/// strip, empty the summary or disable the toolbar.
fn catalog_counts_available(
    can_read: bool,
    loading: bool,
    has_error: bool,
    data_is_null: bool,
    rows_empty: bool,
) -> bool {
    can_read && (!rows_empty || (!has_error && !loading && !data_is_null))
}

/// The no-match panel shows when nothing matches. With rows present that is the
/// only condition: an in-flight or failed refetch keeps the panel (and its
/// focused "Clear filters") mounted. With no rows it waits for a settled catalog.
fn no_match_visible(
    can_read: bool,
    loading: bool,
    has_error: bool,
    rows_empty: bool,
    filtered_empty: bool,
) -> bool {
    can_read && filtered_empty && (!rows_empty || (!loading && !has_error))
}

/// Whether `row` belongs under the catalog sub-tab `key`. Shared by both the
/// filtered grid and the count badge on each tab button; unknown keys match every row.
fn catalog_tab_matches(key: &str, row: &Value) -> bool {
    match key {
        "installed" => installed(row),
        "updates" => row["update_available"] == true,
        _ => true,
    }
}

fn marketplace_tab_counts(
    rows: &[Value],
    plugins_data: &Value,
    include_catalog: bool,
    include_plugins: bool,
) -> Vec<(String, TabCount)> {
    let mut counts = Vec::with_capacity(4);
    if include_catalog {
        let installed_count = rows
            .iter()
            .filter(|row| catalog_tab_matches("installed", row))
            .count();
        let updates_count = rows
            .iter()
            .filter(|row| catalog_tab_matches("updates", row))
            .count();
        counts.push(("catalog".into(), TabCount::neutral(rows.len())));
        counts.push(("installed".into(), TabCount::neutral(installed_count)));
        counts.push((
            "updates".into(),
            TabCount::with_tone(updates_count, (updates_count > 0).then_some("warn")),
        ));
    }
    if include_plugins && !plugins_data.is_null() {
        let plugin_count = plugin_rows_ref(plugins_data).len();
        counts.push(("plugins".into(), TabCount::neutral(plugin_count)));
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_contention_leaves_the_package_idle_and_retryable() {
        for (code, expected) in [
            ("LIFECYCLE_ADMISSION_UNAVAILABLE", "idle"),
            ("CONFLICT", "failed"),
        ] {
            let mut job = PackageJob::new("install", 1, &json!({}));
            job.reject(&af_web_core::api::ApiError {
                status: 409,
                code: Some(code.into()),
                message: "fixture diagnostic".into(),
            });
            assert!(!job.active && !job.accepted);
            assert_eq!(job.status, expected);
            assert_eq!(job.error.as_deref(), Some("fixture diagnostic"));
        }
    }

    #[test]
    fn permanent_purge_requires_exact_package_id_and_uninstall_action() {
        assert!(!requires_purge_confirmation("install", true));
        assert!(!requires_purge_confirmation("reinstall", true));
        assert!(!requires_purge_confirmation("uninstall", false));
        assert!(requires_purge_confirmation("uninstall", true));
        assert!(requires_purge_confirmation("purge", false));
        assert!(requires_purge_confirmation("purge", true));
        assert!(purge_confirmed("sonarr", false, ""));
        assert!(!purge_confirmed("sonarr", true, "Sonarr"));
        assert!(!purge_confirmed("sonarr", true, "sonarr "));
        assert!(!purge_confirmed("", true, ""));
        assert!(purge_confirmed("sonarr", true, "sonarr"));
        assert!(!purge_confirmed(
            "rclone",
            requires_purge_confirmation("purge", false),
            ""
        ));
        assert!(purge_confirmed(
            "rclone",
            requires_purge_confirmation("purge", false),
            "rclone"
        ));
        assert_eq!(
            lifecycle_path("sonarr", "uninstall", false),
            "/api/v1/admin/packages/sonarr/uninstall"
        );
        assert_eq!(
            lifecycle_path("sonarr", "uninstall", true),
            "/api/v1/admin/packages/sonarr/uninstall?purge=true"
        );
        assert_eq!(
            lifecycle_path("legacy%2Fid", "install", true),
            "/api/v1/admin/packages/legacy%2Fid/install"
        );
    }

    #[test]
    fn typed_lifecycle_outcomes_preserve_progress_and_version_evidence() {
        let outcome = MarketplaceJobOutcome {
            job_id: "job-1".into(),
            action: "update".into(),
            status: "completed".into(),
            started_at: "start".into(),
            finished_at: "finish".into(),
            expected_target_version: Some("2.0".into()),
            achieved_version: Some("2.0".into()),
            ..Default::default()
        };
        let mut payload = serde_json::to_value(outcome).unwrap();
        payload["progress"] = json!(100);
        payload["target_mismatch"] = json!(false);
        let normalized = lifecycle_payload(&payload);
        assert_eq!(normalized["progress"], 100);
        assert_eq!(normalized["achieved_version"], "2.0");
        assert_eq!(normalized["target_mismatch"], false);
        let legacy = json!({"status":"failed","error":"legacy failure"});
        assert_eq!(lifecycle_payload(&legacy), legacy);
        let mut job = PackageJob::new("update", 1, &json!({"latest_version":"2.0"}));
        job.accepted = true;
        job.job_id = "job-1".into();
        assert!(job.observe(&payload));
        assert!(!job.active);
        assert_eq!(job.status, "completed");
    }

    #[test]
    fn lifecycle_observation_rejects_stale_and_identity_free_terminal_receipts() {
        let mut job = PackageJob::new("install", 1, &json!({}));
        assert!(!job.observe(&json!({"status":"completed"})));
        job.accepted = true;
        assert!(!job.observe(&json!({"status":"completed"})));
        job.job_id = "current".into();
        assert!(!job.observe(&json!({"job_id":"old","action":"install","status":"completed"})));
        assert!(
            !job.observe(&json!({"job_id":"current","action":"uninstall","status":"completed"}))
        );
        assert!(job.active);
        assert!(job.observe(&json!({"job_id":"current","action":"install","status":"failed","error":"installer failed"})));
        assert_eq!(job.error.as_deref(), Some("installer failed"));
    }

    #[test]
    fn typed_catalog_preserves_lifecycle_and_unknown_capabilities() {
        let value = catalog_row(
            json!({"id":"bazarr","name":"Bazarr","desc":"Subtitles","hits":5,"category":"Media","status":"installing","progress":34,"log_line":"Pulling archive","custom_field":true}),
        );
        assert_eq!(value["name"], "Bazarr");
        assert_eq!(value["progress"], 34);
        assert_eq!(value["log_line"], "Pulling archive");
        assert_eq!(value["custom_field"], true);
        assert!(value["inventory_known"].is_null());
        assert_eq!(status_label("installing"), "Installing");
        let installed = catalog_row(
            json!({"id":"bazarr","name":"Bazarr","desc":"","hits":0,"category":"Media","status":"installed","progress":100,"installed_version":"1.1.0"}),
        );
        assert!(super::installed(&installed));
        assert_eq!(installed["installed_version"], "1.1.0");
        assert_eq!(status_label("installed"), "Installed");
        let partial = json!({"id":"legacy","description":"Legacy catalog"});
        assert_eq!(catalog_row(partial.clone()), partial);
    }

    #[test]
    fn proxy_permits_bound_concurrency_and_release_on_drop() {
        let count = Rc::new(Cell::new(0));
        let mut permits = (0..4)
            .map(|_| InFlightRequest::acquire(&count).unwrap())
            .collect::<Vec<_>>();
        assert!(InFlightRequest::acquire(&count).is_none());
        permits.pop();
        assert_eq!(count.get(), 3);
        assert!(InFlightRequest::acquire(&count).is_some());
        drop(permits);
        assert_eq!(count.get(), 0);
    }

    #[test]
    fn lifecycle_state_helpers_keep_failures_and_actions_distinct() {
        assert!(action_matches("uninstall", "remove"));
        assert!(!action_matches("update", "install"));
        assert!(lifecycle("queued"));
        assert_eq!(status_label("install_failed"), "Failed");
        assert_eq!(phase("update"), "updating");
        assert_eq!(
            crate::tabs::services::launch_url_with_host(
                &json!({"id":"sonarr", "default_port":8989}),
                &json!({"baseDomain":"example.com/path"}),
                Some("localhost")
            )
            .as_deref(),
            Some("http://localhost:8989")
        );
    }

    #[test]
    fn split_template_placeholder_extracts_prefix_and_suffix() {
        assert_eq!(
            split_template_placeholder("Type {id} to confirm permanent deletion", "{id}"),
            Some(("Type ", " to confirm permanent deletion"))
        );
        assert_eq!(
            split_template_placeholder("输入 {id} 确认永久删除", "{id}"),
            Some(("输入 ", " 确认永久删除"))
        );
        assert_eq!(split_template_placeholder("No placeholder", "{id}"), None);
    }

    #[test]
    fn marketplace_tab_counts_reflect_catalog_updates_and_loaded_plugins() {
        let rows = vec![
            json!({"id": "sonarr", "status": "installed", "update_available": true}),
            json!({"id": "bazarr", "status": "stopped", "update_available": false}),
            json!({"id": "deluge", "status": "uninstalled", "update_available": false}),
        ];
        // Plugins unknown (Value::Null) -> omit plugins count; updates > 0 -> warn tone.
        assert_eq!(
            marketplace_tab_counts(&rows, &Value::Null, true, true),
            vec![
                ("catalog".into(), TabCount::neutral(3)),
                ("installed".into(), TabCount::neutral(2)),
                ("updates".into(), TabCount::warn(1)),
            ]
        );
        // Plugins loaded + 0 updates -> neutral tone on updates, plugins count present.
        let no_updates = vec![json!({"id": "deluge", "status": "uninstalled"})];
        let plugins = json!({"plugins": [{"id": "telemetry-inspector"}]});
        assert_eq!(
            marketplace_tab_counts(&no_updates, &plugins, true, true),
            vec![
                ("catalog".into(), TabCount::neutral(1)),
                ("installed".into(), TabCount::neutral(0)),
                ("updates".into(), TabCount::neutral(0)),
                ("plugins".into(), TabCount::neutral(1)),
            ]
        );
        // Forbidden catalog -> omit catalog counts, keep plugins when allowed.
        assert_eq!(
            marketplace_tab_counts(&rows, &plugins, false, true),
            vec![("plugins".into(), TabCount::neutral(1))]
        );
        // The counts and the filtered list share one predicate, for every catalog tab.
        let counted = marketplace_tab_counts(&rows, &Value::Null, true, false);
        for (key, count) in counted {
            assert_eq!(
                count.text.parse::<usize>().unwrap(),
                rows.iter()
                    .filter(|row| catalog_tab_matches(&key, row))
                    .count(),
                "count for {key} must equal the rows its tab filter shows"
            );
        }
    }

    #[test]
    fn catalog_counts_are_real_only_with_rows_or_a_settled_catalog() {
        // Loaded catalog with rows -> counts, summary and live toolbar.
        assert!(catalog_counts_available(true, false, false, false, false));

        // Loaded but empty catalog -> real zero counts.
        assert!(catalog_counts_available(true, false, false, false, true));

        // Initial load (loading=true, data=Null, no rows) -> not real; toolbar disabled.
        assert!(!catalog_counts_available(true, true, false, true, true));

        // Error on initial load (error=Some, default empty array, no rows) -> not real.
        assert!(!catalog_counts_available(true, false, true, false, true));

        // Forbidden (can_read=false) -> not real, even if stale rows exist.
        assert!(!catalog_counts_available(false, false, false, false, false));

        // Refreshing with cached rows -> still real.
        assert!(catalog_counts_available(true, true, false, false, false));

        // One failed poll while cached rows remain -> the counts stay.
        assert!(catalog_counts_available(true, false, true, false, false));
    }

    #[test]
    fn no_match_panel_survives_a_refetch_once_rows_are_present() {
        // Rows present, nothing matches: the panel shows whatever the fetch is doing.
        assert!(no_match_visible(true, false, false, false, true));
        assert!(no_match_visible(true, true, false, false, true));
        assert!(no_match_visible(true, false, true, false, true));
        assert!(no_match_visible(true, true, true, false, true));

        // Something matches: no panel.
        assert!(!no_match_visible(true, false, false, false, false));
        assert!(!no_match_visible(true, true, false, false, false));

        // No rows: only a settled, error-free catalog shows the panel.
        assert!(no_match_visible(true, false, false, true, true));
        assert!(!no_match_visible(true, true, false, true, true));
        assert!(!no_match_visible(true, false, true, true, true));

        // Forbidden: never.
        assert!(!no_match_visible(false, false, false, false, true));
    }
}
