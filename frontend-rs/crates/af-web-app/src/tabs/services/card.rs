//! `ServiceCard` (one runtime unit) and `ReleaseVersion` (also rendered by Marketplace).
use super::helpers::*;
use super::launch::launch_app;
use super::outline::{is_outline_service, OutlineManagerAccess};
use super::restart::CoreRestartTracker;
use super::service_credentials::ServiceCredentials;
use crate::state::{app, PeerArea, TabId};
use crate::tabs::l10n::{tt, tt_with, ActionMenu, Badge, ConfirmDialog, Modal};
use af_web_core::api::ApiClient;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use wasm_bindgen_futures::spawn_local;

static NEXT_COMPS_LABEL_ID: AtomicU64 = AtomicU64::new(1);

fn action_icon(key: &str) -> IconName {
    match key {
        "open" => IconName::ExternalLink,
        "logs" => IconName::FileText,
        "update" => IconName::CircleArrowUp,
        "start" => IconName::Play,
        "stop" => IconName::Square,
        _ => IconName::RotateCw,
    }
}

fn busy_action_label(busy: &str, translate: impl Fn(&str) -> String) -> String {
    match busy {
        "start" => translate("Starting…"),
        "stop" => translate("Stopping…"),
        _ => translate("Restarting…"),
    }
}

fn should_probe_failed_logo(
    img_failed: bool,
    has_src: bool,
    prev_epoch: u64,
    next_epoch: u64,
) -> bool {
    img_failed && has_src && next_epoch != prev_epoch
}

fn component_dot_tone(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "running" | "active" | "installed" | "healthy" => "",
        "failed" | "error" | "unhealthy" | "install_failed" => "bad",
        "degraded" | "warning" | "warn" => "warn",
        "starting" | "restarting" | "installing" | "updating" | "reinstalling" | "uninstalling"
        | "removing" | "queued" => "accent",
        _ => "muted",
    }
}

/// `"{status} · {role}"` for one component row, e.g. `exited · optional`. Both halves are
/// looked up as lower-case catalog keys (the systemd states and `required`/`optional`),
/// so the line reads in one case whatever the API sends; an empty status is `unknown`
/// and an empty role is `required`.
fn format_component_meta(status: &str, role: &str, translate: impl Fn(&str) -> String) -> String {
    let lookup = |raw: &str, fallback: &str| {
        let key = raw.trim().to_ascii_lowercase();
        translate(if key.is_empty() { fallback } else { &key })
    };
    format!(
        "{} · {}",
        lookup(status, "unknown"),
        lookup(role, "required")
    )
}

#[component]
pub(in crate::tabs) fn ReleaseVersion(info: Signal<Value>) -> impl IntoView {
    let context = app();
    move || {
        info.with(|row| {
            let version = field(row, &["latest_version"]);
            let version = version.trim_start_matches(['v', 'V']);
            let url = safe_release_url(row);
            let label = match (url.is_some(), version.is_empty()) {
                (true, true) => tt(context, "View release notes"),
                (false, true) => tt(context, "Update available"),
                (link, false) => tt_with(
                    context,
                    if link {
                        "Release notes for {version}"
                    } else {
                        "Available version {version}"
                    },
                    &[("version", &format!("v{version}"))],
                ),
            };
            match url {
                Some(href) => view! {
                    <a
                        class="af-release-link"
                        href=href
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        {label}
                    </a>
                }
                .into_any(),
                None => view! { <span class="af-release-text">{label}</span> }.into_any(),
            }
        })
    }
}

#[component]
pub(super) fn ServiceCard(
    id: String,
    rows: Signal<Vec<Value>>,
    refresh: Callback<()>,
    inventory_loaded_epoch: Signal<u64>,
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
    let info: Signal<Value> = Memo::new(move |_| {
        rows.with(|rows| {
            id.with_value(|id| {
                rows.iter()
                    .find(|v| field(v, &["slug", "id", "name"]) == *id)
                    .cloned()
            })
            .unwrap_or_default()
        })
    })
    .into();
    let busy = RwSignal::new(String::new());
    let action_ticket = RwSignal::new(0u64);
    let img_failed = RwSignal::new(false);
    let probe_ticket = RwSignal::new(0u64);
    let logo_probe = StoredValue::new_local(
        None::<(
            web_sys::Element,
            gloo_events::EventListener,
            gloo_events::EventListener,
        )>,
    );
    let last_loaded_epoch = std::cell::Cell::new(inventory_loaded_epoch.get_untracked());
    on_cleanup(move || logo_probe.set_value(None));
    let icon_src = Memo::new(move |_| info.with(safe_service_icon));
    let service_name = Memo::new(move |_| info.with(|v| field(v, &["name", "slug", "id"])));
    let subtitle = Memo::new(move |_| {
        info.with(|value| {
            service_subtitle(value)
                .split(" · ")
                .map(|label| tt(context, label))
                .collect::<Vec<_>>()
                .join(" · ")
        })
    });
    let comps_label_id = format!(
        "af-svc-comps-label-{}",
        NEXT_COMPS_LABEL_ID.fetch_add(1, Ordering::Relaxed)
    );
    let confirm_action = RwSignal::new(None::<&'static str>);
    let credentials_open = RwSignal::new(false);
    let outline_open = RwSignal::new(false);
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
    let confirm_open = RwSignal::new(false);
    let stop_confirm_open = RwSignal::new(false);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(String::new());
        confirm_open.set(false);
        stop_confirm_open.set(false);
        confirm_action.set(None);
        credentials_open.set(false);
        outline_open.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Services) {
            action_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(String::new());
            confirm_open.set(false);
            stop_confirm_open.set(false);
            confirm_action.set(None);
        }
    });
    Effect::new(move |_| {
        if !confirm_open.get() {
            confirm_action.set(None);
        }
    });
    Effect::new(move |_| {
        icon_src.track();
        probe_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        logo_probe.set_value(None);
        img_failed.set(false);
    });
    // Retry a previously failed logo silently off-DOM when an inventory refresh succeeds so
    // transient fetch blips recover without flickering the live card back and forth.
    Effect::new(move |_| {
        let next_epoch = inventory_loaded_epoch.get();
        let prev_epoch = last_loaded_epoch.replace(next_epoch);
        let url = icon_src.get_untracked();
        if !should_probe_failed_logo(
            img_failed.get_untracked(),
            url.is_some(),
            prev_epoch,
            next_epoch,
        ) {
            return;
        }
        let Some(url) = url else {
            return;
        };
        let Some(probe) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.create_element("img").ok())
        else {
            return;
        };
        probe_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = probe_ticket.get_untracked();
        let on_load = gloo_events::EventListener::once(&probe, "load", move |_| {
            if probe_ticket.try_get_untracked() == Some(ticket) {
                let _ = img_failed.try_set(false);
                let _ = logo_probe.try_update_value(Option::take);
            }
        });
        let on_error = gloo_events::EventListener::once(&probe, "error", move |_| {
            if probe_ticket.try_get_untracked() == Some(ticket) {
                let _ = logo_probe.try_update_value(Option::take);
            }
        });
        let probe_el = probe.clone();
        logo_probe.set_value(Some((probe, on_load, on_error)));
        let _ = probe_el.set_attribute("src", &url);
    });
    let operation_pending = Signal::derive(move || {
        !busy.with(String::is_empty)
            || is_restarting.get()
            || info.with(|row| {
                package_operation(row).is_some()
                    || updating_units.with(|units| units.contains(&field(row, &["id"])))
            })
    });
    let action = move |action: &'static str| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Services)
            || operation_pending.get_untracked()
        {
            return;
        }
        let row = info.get_untracked();
        if !can_control_runtime(&row, action) {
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
            tt(context, "Restarting…")
        } else if info.with(|row| updating_units.with(|units| units.contains(&field(row, &["id"]))))
        {
            tt(context, "Updating…")
        } else if busy.get().is_empty() {
            info.with(|value| {
                let status = package_operation(value)
                    .map(str::to_owned)
                    .unwrap_or_else(|| field(value, &["status"]));
                tt(
                    context,
                    match status.as_str() {
                        "running" => "Services.statusRunning",
                        "stopped" => "Services.statusStopped",
                        "failed" | "install_failed" => "Services.statusFailed",
                        "Integrated" | "integrated" => "Services.badgeIntegrated",
                        "installing" | "reinstalling" => "Installing",
                        "updating" => "Updating",
                        "uninstalling" | "removing" => "Uninstalling",
                        "queued" => "Queued",
                        _ => &status,
                    },
                )
            })
        } else {
            busy.with(|op| busy_action_label(op, |key| tt(context, key)))
        }
    });
    let trigger_check_update = move |_| {
        let pkg_id = info.with_untracked(|v| field(v, &["id"]));
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Marketplace)
            || pkg_id.is_empty()
            || info.with_untracked(core_service)
            || operation_pending.get_untracked()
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
            || !info.with_untracked(has_available_update)
            || operation_pending.get_untracked()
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
    let on_confirm_stop = Callback::new(move |(): ()| {
        stop_confirm_open.set(false);
        action("stop");
    });
    let open_logs = move |_| {
        if context.is_admin() && context.can_read_area(PeerArea::Services) {
            selected.set(Some(info.get_untracked()));
            logs_open.set(true);
        }
    };
    let lead = Memo::new(move |_| {
        if !context.is_admin() {
            return launch.with(|url| url.is_some().then_some("open"));
        }
        Some(info.with(|row| {
            if operation_pending.get() || attention(row) {
                "logs"
            } else if stopped(row)
                && can_control_runtime(row, "start")
                && context.can_write_area(PeerArea::Services)
            {
                "start"
            } else if has_available_update(row) && context.can_write_area(PeerArea::Marketplace) {
                "update"
            } else if launch.with(Option::is_some) {
                "open"
            } else {
                "logs"
            }
        }))
    });
    let row_action = move |key: &'static str, primary: bool| {
        let tone = if primary {
            Some("accent")
        } else if key == "stop" {
            Some("danger")
        } else {
            None
        };
        let btn_class = if primary {
            "af-v2-btn af-v2-btn--sm af-svc-lead"
        } else {
            "af-btn"
        };
        let icon = action_icon(key);
        match key {
            "open" => view! {
                <a class=btn_class data-tone=tone
                    href=move || launch.get() target="_blank" rel="noopener noreferrer"
                    on:click=move |event| {
                        if let Some(destination) = launch.get_untracked() {
                            info.with_untracked(|row| launch_app(context, event, row, &destination));
                        }
                    }>
                    <Icon name=icon />
                    <span>{move || tt(context, "Open App")}</span>
                </a>
            }.into_any(),
            "logs" => view! {
                <button type="button" class=btn_class data-tone=tone
                    disabled=move || !context.can_read_area(PeerArea::Services)
                    title=move || context.area_block_reason(PeerArea::Services, false).unwrap_or_default()
                    on:click=open_logs>
                    <Icon name=icon />
                    <span>{move || tt(context, "Logs")}</span>
                </button>
            }.into_any(),
            "update" => view! {
                <button type="button" class=btn_class data-tone=tone
                    disabled=move || operation_pending.get() || !context.can_write_area(PeerArea::Marketplace)
                    title=move || context.area_block_reason(PeerArea::Marketplace, true).unwrap_or_default()
                    on:click=trigger_update>
                    <Icon name=icon />
                    <span>{move || info.with(|row| tt_with(context, "Update {name}", &[("name", &field(row, &["name", "slug", "id"]))]))}</span>
                </button>
            }.into_any(),
            _ => view! {
                <button type="button" class=btn_class data-tone=tone
                    disabled=move || operation_pending.get() || !context.can_write_area(PeerArea::Services)
                        || !info.with(|row| can_control_runtime(row, key))
                    title=move || context.area_block_reason(PeerArea::Services, true).unwrap_or_else(|| {
                        tt(context, if info.with(shared_vhost) {
                            "Shared gateway: use the Apache service controls"
                        } else if info.with(|v| v["managed_by"] == "embedded") {
                            "Runs inside the API process"
                        } else { "Control service" })
                    })
                    on:click=move |_| {
                        if !context.can_write_area_untracked(PeerArea::Services)
                            || operation_pending.get_untracked()
                            || !info.with_untracked(|row| can_control_runtime(row, key))
                        {
                            return;
                        }
                        if key == "stop" {
                            confirm_open.set(false);
                            confirm_action.set(None);
                            stop_confirm_open.set(true);
                        } else if info.with_untracked(is_failed_install) {
                            stop_confirm_open.set(false);
                            confirm_action.set(Some(key));
                            confirm_open.set(true);
                        } else {
                            action(key);
                        }
                    }>
                    <Icon name=icon />
                    <span>{move || tt(context, match key { "start" => "Start", "stop" => "Stop", _ => "Restart" })}</span>
                </button>
            }.into_any(),
        }
    };
    view! {
        <article class="af-service-tile af-v2-panel af-svc-card">
            <div class="af-svc-card-head">
                {move || {
                    let src = icon_src.get().filter(|_| !img_failed.get());
                    match src {
                        Some(src) => view! {
                            <img
                                src=src
                                alt=move || service_name.get()
                                class="af-v2-logo af-svc-logo"
                                on:error=move |_| img_failed.set(true)
                            />
                        }
                        .into_any(),
                        None => view! {
                            <span class="af-v2-logo-fallback af-svc-logo-fallback" aria-hidden="true">
                                <Icon name=IconName::Server />
                            </span>
                        }
                        .into_any(),
                    }
                }}
                <div class="af-svc-card-main">
                    <div class="af-svc-card-title">
                        <h3 title=move || service_name.get()>
                            <span class="af-svc-card-name">
                                {move || service_name.get()}
                            </span>
                        </h3>
                        <p class="af-svc-card-sub">{move || subtitle.get()}</p>
                    </div>
                    <span class="af-svc-status">
                        <Show when=move || info.with(|value| value["managed_by"] == "embedded")>
                            <span class="af-tag af-tag-accent af-svc-tag-static">
                                {move || tt(context, "Services.badgeIntegrated")}
                            </span>
                        </Show>
                        <Show when=move || !operation_pending.get() && info.with(|value| attention(value) && !running(value))>
                            <Badge label=status_label tone="danger" />
                        </Show>
                        <Show when=move || !operation_pending.get() && info.with(running)>
                            <Badge label=status_label tone="success" />
                        </Show>
                        <Show when=move || !operation_pending.get() && info.with(|value| running(value) && attention(value))>
                            <Badge label=Signal::derive(move || tt(context, "Needs attention")) tone="warning" />
                        </Show>
                        <Show when=move || !operation_pending.get() && info.with(|value| !attention(value) && !running(value))>
                            <Badge label=status_label tone="muted" />
                        </Show>
                        <Show when=move || operation_pending.get()>
                            <Badge label=status_label tone="indigo" />
                        </Show>
                    </span>
                </div>
            </div>
            <dl class="af-v2-facts af-v2-facts--3 af-svc-facts">
                <div>
                    <dt>{move || tt(context, "Version")}</dt>
                    <dd class="af-svc-version-dd">
                        <span class="af-svc-version-value">
                            {move || {
                                info.with(|v| {
                                    let version = field(v, &["installed_version", "version"]);
                                    if version.is_empty() {
                                        tt(context, "Unreported")
                                    } else {
                                        tt(context, &version)
                                    }
                                })
                            }}
                        </span>
                        <Show when=move || info.with(has_available_update)>
                            <ReleaseVersion info />
                        </Show>
                    </dd>
                </div>
                <div>
                    <dt>{move || tt(context, "Uptime")}</dt>
                    <dd>{move || info.with(|info| uptime_text(&crate::tabs::l10n::locale(context), info))}</dd>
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
                                let is_port = label == "Port";
                                view! {
                                    <div>
                                        <dt>{move || tt(context, label)}</dt>
                                        <dd class:af-svc-port-dd=is_port>
                                            <span class="af-svc-fact-value">{move || tt(context, &value)}</span>
                                            {default_badge.map(|badge| view! {
                                                <span
                                                    class="af-svc-def-port"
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
                <p role="note" class="af-svc-note-warn">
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
                <div role="status" class="af-v2-callout af-svc-failed-install" data-tone="bad">
                    <p class="af-v2-callout-title">
                        <Icon name=IconName::CircleAlert />
                        <strong>
                            {move || tt(context, "Install failed — rollback or recovery is unconfirmed.")}
                        </strong>
                    </p>
                    <p class="af-svc-failed-detail">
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
                <p role="status" class="af-svc-note-bad">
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
                <div class="af-svc-comps-block">
                    <span id=comps_label_id.clone() class="af-svc-comps-label">
                        {move || tt(context, "Service components")}
                    </span>
                    <ul
                        aria-labelledby=comps_label_id.clone()
                        class="af-v2-rows af-svc-comps"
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
                                        let tone = component_dot_tone(&comp_status);
                                        let meta = format_component_meta(
                                            &comp_status,
                                            &comp_role,
                                            |key| tt(context, key),
                                        );
                                        view! {
                                            <li class="af-v2-row af-svc-comp">
                                                <span
                                                    class="af-v2-dot"
                                                    data-tone=tone
                                                    aria-hidden="true"
                                                ></span>
                                                <span class="af-svc-comp-unit">{comp_unit}</span>
                                                <span class="af-svc-comp-meta">{meta}</span>
                                            </li>
                                        }
                                    })
                                    .collect_view()
                            })
                        }}
                    </ul>
                </div>
            </Show>
            <Show when=move || context.is_admin() || lead.get().is_some()>
                <div class="af-actions af-svc-card-foot">
                    {move || lead.get().map(|key| row_action(key, true))}
                    <span class="af-svc-foot-spacer" aria-hidden="true"></span>
                    <Show when=move || context.is_admin() && info.with(|v| v["enabled"].is_boolean())>
                        <p
                            class="af-svc-boot"
                            title=move || tt(
                                context,
                                "The service API supports start, stop, and restart. Boot policy is managed on the host.",
                            )
                        >
                            <Icon name=IconName::Power />
                            <span>
                                {move || {
                                    info.with(|v| tt(
                                        context,
                                        if v["enabled"] == true {
                                            "Enabled at boot"
                                        } else {
                                            "Disabled at boot"
                                        },
                                    ))
                                }}
                            </span>
                        </p>
                    </Show>
                    <Show when=move || context.is_admin()>
                        <ActionMenu label=Signal::derive(move || {
                            let name = info.with(|v| field(v, &["name", "slug", "id"]));
                            tt_with(context, "More actions for {name}", &[("name", &name)])
                        })>
                            {["open", "logs", "update", "start", "restart"].into_iter().map(|key| {
                                view! {
                                    <Show when=move || lead.get() != Some(key) && match key {
                                        "open" => launch.with(Option::is_some),
                                        "update" => info.with(has_available_update),
                                        _ => true,
                                    }>
                                        {row_action(key, false)}
                                    </Show>
                                }
                            }).collect_view()}
                            <Show when=move || !credentials.with(Vec::is_empty)>
                                <button type="button" class="af-btn" on:click=move |_| {
                                    if context.is_admin_untracked() && context.can_read_area_untracked(PeerArea::Services) {
                                        credentials_open.set(true);
                                    }
                                }>
                                    <Icon name=IconName::Key />
                                    <span>{move || tt(context, "Service credentials")}</span>
                                </button>
                            </Show>
                            <Show when=move || !context.is_remote() && info.with(is_outline_service)>
                                <button type="button" class="af-btn" on:click=move |_| {
                                    if context.is_admin_untracked() && !context.is_remote_untracked() {
                                        outline_open.set(true);
                                    }
                                }>
                                    <Icon name=IconName::ShieldCheck />
                                    <span>{move || tt(context, "Outline Manager access")}</span>
                                </button>
                            </Show>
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
                                    <Icon name=IconName::Globe />
                                    <span>{move || tt(context, "External access")}</span>
                                </button>
                            </Show>
                            <Show when=move || info.with(|v| !core_service(v) && !field(v, &["id"]).is_empty())>
                                <button
                                    type="button"
                                    class="af-btn"
                                    disabled=move || {
                                        operation_pending.get() || !context.can_write_area(PeerArea::Marketplace)
                                            || checking_units.with(|set| set.contains(&info.with(|v| field(v, &["id"]))))
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(PeerArea::Marketplace, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=trigger_check_update
                                >
                                    <Icon name=IconName::CircleArrowUp />
                                    <span>
                                        {move || {
                                            let pid = info.with(|v| field(v, &["id"]));
                                            if checking_units.with(|set| set.contains(&pid)) {
                                                tt(context, "Checking…")
                                            } else {
                                                tt(context, "Check update")
                                            }
                                        }}
                                    </span>
                                </button>
                            </Show>
                            <hr class="af-v2-divider" />
                            {row_action("stop", false)}
                        </ActionMenu>
                    </Show>
                </div>
            </Show>
            // Each confirm mounts only while it is open (as the credentials and Outline
            // dialogs do), so a page of admin cards carries no hidden `<dialog>`s. Modal's
            // cleanup closes the dialog and returns focus to the "⋯" trigger on unmount.
            <Show when=move || context.is_admin()>
                <Show when=move || stop_confirm_open.get()>
                    <ConfirmDialog
                        open=stop_confirm_open
                        danger=true
                        title=Signal::derive(move || {
                            let name = info.with(|v| field(v, &["name", "slug", "id"]));
                            tt_with(context, "Stop {name}?", &[("name", &name)])
                        })
                        message=Signal::derive(move || {
                            tt(
                                context,
                                "Stopping this service interrupts active connections until started again.",
                            )
                        })
                        confirm_label=Signal::derive(move || {
                            let name = info.with(|row| field(row, &["name", "slug", "id"]));
                            tt_with(context, "Stop {name}", &[("name", &name)])
                        })
                        on_confirm=on_confirm_stop
                    />
                </Show>
                <Show when=move || confirm_open.get()>
                    <ConfirmDialog
                        open=confirm_open
                        title=Signal::derive(move || {
                            let name = info.with(|v| field(v, &["name", "slug", "id"]));
                            match confirm_action.get() {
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
                        message=Signal::derive(move || {
                            tt(
                                context,
                                "The previous install failed and recovery state is unconfirmed. Review installation logs before continuing.",
                            )
                        })
                        confirm_label=Signal::derive(move || {
                            let name = info.with(|row| field(row, &["name", "slug", "id"]));
                            let key = match confirm_action.get() {
                                Some("start") => "Start {name}",
                                _ => "Restart {name}",
                            };
                            tt_with(context, key, &[("name", &name)])
                        })
                        on_confirm=on_confirm_control
                    />
                </Show>
                <Show when=move || credentials_open.get() && context.can_read_area(PeerArea::Services)>
                    <Modal open=credentials_open title=Signal::derive(move || info.with(|row| {
                        tt_with(context, "Credentials for {name}", &[("name", &field(row, &["name", "slug", "id"]))])
                    }))>
                        <ServiceCredentials credentials />
                    </Modal>
                </Show>
                <Show when=move || outline_open.get() && !context.is_remote()>
                    <Modal
                        open=outline_open
                        title=Signal::derive(move || tt(context, "Outline Manager access"))
                    >
                        <OutlineManagerAccess />
                    </Modal>
                </Show>
            </Show>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_icon_maps_service_actions_to_expected_lucide_icons() {
        assert_eq!(action_icon("open"), IconName::ExternalLink);
        assert_eq!(action_icon("logs"), IconName::FileText);
        assert_eq!(action_icon("update"), IconName::CircleArrowUp);
        assert_eq!(action_icon("start"), IconName::Play);
        assert_eq!(action_icon("stop"), IconName::Square);
        assert_eq!(action_icon("restart"), IconName::RotateCw);
    }

    #[test]
    fn component_dot_tone_classifies_unit_states() {
        assert_eq!(component_dot_tone("running"), "");
        assert_eq!(component_dot_tone("Active"), "");
        assert_eq!(component_dot_tone("failed"), "bad");
        assert_eq!(component_dot_tone("install_failed"), "bad");
        assert_eq!(component_dot_tone("degraded"), "warn");
        assert_eq!(component_dot_tone("restarting"), "accent");
        assert_eq!(component_dot_tone("stopped"), "muted");
        assert_eq!(component_dot_tone(""), "muted");
    }

    #[test]
    fn format_component_meta_uses_defaults_for_missing_fields() {
        let passthrough = |key: &str| key.to_string();
        assert_eq!(
            format_component_meta("running", "required", passthrough),
            "running · required"
        );
        assert_eq!(
            format_component_meta("", "", passthrough),
            "unknown · required"
        );
        assert_eq!(
            format_component_meta("  ", " ", passthrough),
            "unknown · required"
        );
        assert_eq!(
            format_component_meta("failed", "optional", passthrough),
            "failed · optional"
        );
        assert_eq!(
            format_component_meta("Exited", "Optional", passthrough),
            "exited · optional"
        );
        let translated = |key: &str| match key {
            "unknown" => "unbekannt".to_string(),
            "required" => "erforderlich".to_string(),
            "optional" => "optional".to_string(),
            "exited" => "beendet".to_string(),
            "activating" => "wird aktiviert".to_string(),
            other => other.to_string(),
        };
        assert_eq!(
            format_component_meta("", "", translated),
            "unbekannt · erforderlich"
        );
        assert_eq!(
            format_component_meta("exited", "optional", translated),
            "beendet · optional"
        );
        assert_eq!(
            format_component_meta("ACTIVATING", "", translated),
            "wird aktiviert · erforderlich"
        );
    }

    #[test]
    fn format_component_meta_looks_up_every_listed_systemd_state_and_role() {
        // Every state and role this line can show must be a lower-case catalog key
        // (all six catalogs carry them).
        let seen = std::cell::RefCell::new(Vec::<String>::new());
        let record = |key: &str| {
            seen.borrow_mut().push(key.to_string());
            key.to_string()
        };
        for state in [
            "running",
            "active",
            "failed",
            "exited",
            "activating",
            "deactivating",
            "inactive",
            "reloading",
            "",
        ] {
            for role in ["required", "optional", ""] {
                format_component_meta(state, role, record);
            }
        }
        let seen = seen.into_inner();
        assert!(seen.iter().all(|key| *key == key.to_ascii_lowercase()));
        for key in ["unknown", "required", "optional", "exited", "reloading"] {
            assert!(
                seen.iter().any(|seen| seen == key),
                "missing lookup for {key}"
            );
        }
    }

    #[test]
    fn busy_action_label_uses_progressive_pending_keys() {
        let passthrough = |key: &str| key.to_string();
        assert_eq!(busy_action_label("restart", passthrough), "Restarting…");
        assert_eq!(busy_action_label("other", passthrough), "Restarting…");
        assert_eq!(busy_action_label("start", passthrough), "Starting…");
        assert_eq!(busy_action_label("stop", passthrough), "Stopping…");
    }

    #[test]
    fn icon_src_memo_ignores_telemetry_updates_and_changes_only_on_icon_url() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;

        let owner = Owner::new();
        owner.with(|| {
            let info = RwSignal::new(json!({
                "id": "sonarr",
                "name": "Sonarr",
                "cpu_pct": 1.2,
                "memory_mb": 256.0
            }));
            let icon_src = Memo::new(move |_| info.with(safe_service_icon));
            let reads = Arc::new(AtomicUsize::new(0));
            let reads_for_derived = reads.clone();
            let observed = Memo::new(move |_| {
                reads_for_derived.fetch_add(1, Ordering::Relaxed);
                icon_src.get()
            });
            assert_eq!(observed.get().as_deref(), Some("/img/sonarr.png"));
            assert_eq!(reads.load(Ordering::Relaxed), 1);

            // Telemetry poll changes CPU and memory without altering icon_src.
            info.set(json!({
                "id": "sonarr",
                "name": "Sonarr",
                "cpu_pct": 8.5,
                "memory_mb": 312.4
            }));
            assert_eq!(observed.get().as_deref(), Some("/img/sonarr.png"));
            assert_eq!(reads.load(Ordering::Relaxed), 1);

            // Switching to a different service id or core unit updates icon_src.
            info.set(json!({
                "id": "radarr",
                "name": "Radarr",
                "cpu_pct": 1.0
            }));
            assert_eq!(observed.get().as_deref(), Some("/img/radarr.png"));
            assert_eq!(reads.load(Ordering::Relaxed), 2);

            info.set(json!({
                "id": "aetherflow-api",
                "name": "AetherFlow API"
            }));
            assert_eq!(observed.get(), None);
            assert_eq!(reads.load(Ordering::Relaxed), 3);
        });
    }

    #[test]
    fn should_probe_failed_logo_retries_only_after_failure_on_new_refresh() {
        assert!(!should_probe_failed_logo(false, true, 0, 1));
        assert!(!should_probe_failed_logo(true, false, 0, 1));
        assert!(!should_probe_failed_logo(true, true, 1, 1));
        assert!(should_probe_failed_logo(true, true, 0, 1));
        assert!(should_probe_failed_logo(true, true, u64::MAX, 0));
    }
}
