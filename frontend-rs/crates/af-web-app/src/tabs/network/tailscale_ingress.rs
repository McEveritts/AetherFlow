use super::*;
use crate::state::AppContext;
use crate::tabs::busy::BusyGuard;
use af_web_ui::{Icon, IconName};
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct IngressWrite {
    busy: RwSignal<bool>,
    generation: RwSignal<u64>,
}

impl IngressWrite {
    fn new(context: AppContext) -> Self {
        let write = Self {
            busy: RwSignal::new(false),
            generation: RwSignal::new(0),
        };
        Effect::new(move |_| {
            if !context.can_write_area(PeerArea::Network) {
                write
                    .generation
                    .update(|ticket| *ticket = ticket.wrapping_add(1));
                write.busy.set(false);
            }
        });
        write
    }

    fn begin(self, context: AppContext) -> (BusyGuard, impl Fn() -> bool + Copy) {
        let session = context.session_epoch.get_untracked();
        let server = context.server_epoch.get_untracked();
        let grant = context.area_revocation_epoch_untracked(PeerArea::Network);
        self.generation
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = self.generation.get_untracked();
        self.busy.set(true);
        let guard = BusyGuard::for_generation(self.busy, self.generation, ticket);
        let is_current = move || {
            self.generation.try_get_untracked() == Some(ticket)
                && context.session_epoch.try_get_untracked() == Some(session)
                && context.server_epoch.try_get_untracked() == Some(server)
                && context.area_revocation_epoch_untracked(PeerArea::Network) == grant
                && context.can_write_area_untracked(PeerArea::Network)
        };
        (guard, is_current)
    }
}

pub(super) fn normalize_ingress_target(target: String) -> Option<String> {
    let trimmed = target.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn filter_ingress_names(rows: &[Value], focused: Option<&str>) -> Vec<String> {
    let names = rows
        .iter()
        .map(|v| text(v, "appName"))
        .filter(|name| !name.is_empty());
    match focused.and_then(|s| normalize_ingress_target(s.to_string())) {
        Some(target) => names
            .filter(|name| name.eq_ignore_ascii_case(&target))
            .collect(),
        None => names.collect(),
    }
}

pub(super) fn ingress_rows(value: &Value) -> Vec<Value> {
    crate::tabs::contracts::grid_rows::<crate::tabs::contracts::IngressConfig>(&value["configs"])
}

pub(super) fn ingress_form(value: &Value) -> Value {
    let config: AppIngressConfig =
        crate::tabs::contracts::decode::<crate::tabs::contracts::IngressConfig>(value).config();
    json!({
        "publicDomain": config.public_domain,
        "externalAccessEnabled": config.external_access_enabled,
        "tlsEnabled": config.tls_enabled
    })
}

pub(super) fn split_mono_token<'a>(full: &'a str, token: &str) -> Option<(&'a str, &'a str)> {
    if token.is_empty() {
        return None;
    }
    full.split_once(token)
}

fn render_with_mono_token(full: String, token: String) -> AnyView {
    if let Some((prefix, suffix)) = split_mono_token(&full, &token) {
        let prefix = prefix.to_string();
        let suffix = suffix.to_string();
        view! {
            <>
                {prefix}
                <span class="af-v2-mono">{token}</span>
                {suffix}
            </>
        }
        .into_any()
    } else {
        view! { <span>{full}</span> }.into_any()
    }
}

/// The element that has focus now. Read it before awaiting a save.
pub(super) fn focused_element() -> Option<web_sys::Element> {
    web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.active_element())
}

/// Whether a finished save may move focus: only while the user is still where
/// the save left them (on `origin`, on `<body>`, or on a disconnected node).
/// Anywhere else they have moved on, and stealing focus would redirect their
/// typing to another control.
pub(super) fn save_may_move_focus(origin: Option<&web_sys::Element>) -> bool {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return false;
    };
    let Some(active) = document.active_element() else {
        return true;
    };
    !active.is_connected()
        || origin == Some(&active)
        || document
            .body()
            .is_some_and(|body| active.is_same_node(Some(body.as_ref())))
}

#[component]
pub(super) fn ExternalAccessSettings(
    configs: ApiResource,
    focused_app: RwSignal<Option<String>>,
) -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let settings = use_api_when(can_read_settings, "/api/v1/auth/settings".to_string());
    let services = use_api_when(can_read_services, "/api/v1/admin/services".to_string());
    poll_resource_when(services, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Services)
    });
    let sync = IngressWrite::new(context);
    let parsed_configs = Memo::new(move |_| {
        let rows = ingress_rows(&configs.data.get());
        let mut by_name = HashMap::with_capacity(rows.len());
        for row in &rows {
            let name = text(row, "appName");
            if !name.is_empty() {
                by_name.entry(name).or_insert_with(|| row.clone());
            }
        }
        (rows, by_name)
    });
    let visible_names = Memo::new(move |_| {
        let focused = focused_app.get();
        parsed_configs.with(|(rows, _)| filter_ingress_names(rows, focused.as_deref()))
    });
    // Settings → General is the only editor; this view just reports the value.
    let base_domain = Memo::new(move |_| {
        if !can_read_settings.get() {
            return None;
        }
        settings.data.with(|value| {
            value
                .is_object()
                .then(|| text(value, "baseDomain").trim().to_string())
        })
    });
    let service_state = move |name: &str| {
        json_rows(&services.data.get())
            .into_iter()
            .find(|v| {
                ["name", "process", "id"]
                    .into_iter()
                    .any(|key| text(v, key) == name)
            })
            .map(|v| text(&v, "status"))
            .unwrap_or_default()
    };
    view! {
        <div class="min-w-0 max-w-full">
            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head af-section-head">
                    <h3>{move || tt(context, "External access")}</h3>
                    <div class="af-v2-section-actions">
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || {
                                sync.busy.get() || !context.can_write_area(PeerArea::Network)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Network, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if sync.busy.get_untracked()
                                    || !context.can_write_area_untracked(PeerArea::Network)
                                {
                                    return;
                                }
                                let (guard, is_current) = sync.begin(context);
                                spawn_local(async move {
                                    let _guard = guard;
                                    let result = async {
                                        let latest = ApiClient
                                            .get("/api/v1/admin/ingress/configs")
                                            .await
                                            .map_err(|e| e.message)?;
                                        if !is_current() {
                                            return Err(
                                                "Server changed; request cancelled".to_string(),
                                            );
                                        }
                                        let name = latest["configs"]
                                            .as_array()
                                            .and_then(|rows| {
                                                rows.iter().find(|v| v["tlsEnabled"] == true)
                                            })
                                            .map(|value| text(value, "appName"))
                                            .ok_or_else(|| {
                                                "Enable TLS for an application before synchronizing certificates"
                                                    .to_string()
                                            })?;
                                        ApiClient
                                            .put(
                                                &format!(
                                                    "/api/v1/admin/ingress/apps/{}",
                                                    encode(&name)
                                                ),
                                                Some(&json!({"tlsEnabled":true})),
                                            )
                                            .await
                                            .map_err(|e| e.message)?;
                                        Ok::<(), String>(())
                                    }
                                    .await;
                                    if !is_current() {
                                        return;
                                    }
                                    match result {
                                        Ok(()) => {
                                            if context.can_read_area_untracked(PeerArea::Services) {
                                                services.refresh();
                                            }
                                            configs.refresh();
                                            context.toast(
                                                tt(
                                                    context,
                                                    "Let's Encrypt SAN synchronization requested",
                                                ),
                                                false,
                                            );
                                        }
                                        Err(error) => context.toast(tt(context, &error), true),
                                    }
                                });
                            }
                        >
                            <Icon name=IconName::RefreshCw />
                            {move || tt(context, "Sync Let's Encrypt SANs")}
                        </button>
                    </div>
                </div>

                <div class="af-v2-panel">
                    <dl class="af-v2-facts" data-cols="4">
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Base domain")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text af-net-base-domain-val">
                                <span
                                    class=move || {
                                        if base_domain.get().is_some_and(|domain| !domain.is_empty())
                                        {
                                            "af-v2-mono"
                                        } else {
                                            ""
                                        }
                                    }
                                    data-testid="ingress-base-domain"
                                    title=move || base_domain.get().unwrap_or_default()
                                >
                                    {move || {
                                        base_domain
                                            .get()
                                            .filter(|domain| !domain.is_empty())
                                            .unwrap_or_else(|| fmt_or_dash(""))
                                    }}
                                </span>
                                <button
                                    type="button"
                                    class="af-v2-link af-net-inline-link"
                                    on:click=move |_| {
                                        context.navigate_to_subtab(
                                            crate::state::TabId::Settings,
                                            "general",
                                        )
                                    }
                                >
                                    {move || tt(context, "Settings.changeInSettings")}
                                </button>
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">{move || tt(context, "Routing")}</dt>
                            <dd class="af-v2-fact-value af-net-fact-text af-net-routing-val">
                                {move || {
                                    base_domain
                                        .get()
                                        .filter(|domain| !domain.is_empty())
                                        .map(|domain| {
                                            let token = format!("<app>.{domain}");
                                            let full = tt_with(
                                                context,
                                                "<app>.{domain} public",
                                                &[("domain", &domain)],
                                            );
                                            view! {
                                                <span class="af-net-routing-item">
                                                    {render_with_mono_token(full, token)}
                                                </span>
                                            }
                                        })
                                }}
                                <span class="af-net-routing-item">
                                    {move || {
                                        render_with_mono_token(
                                            tt(context, "<app>.aether.local LAN"),
                                            "<app>.aether.local".to_string(),
                                        )
                                    }}
                                </span>
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "Apache2 gateway")}
                            </dt>
                            <dd class="af-v2-fact-value">
                                {move || {
                                    let (label, tone) =
                                        service_state_v2_meta(&service_state("apache2"));
                                    view! {
                                        <span class="af-v2-status" data-tone=tone>
                                            <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                            {tt(context, label)}
                                        </span>
                                    }
                                }}
                            </dd>
                        </div>
                        <div class="af-v2-fact">
                            <dt class="af-v2-fact-label">
                                {move || tt(context, "af-certbot-sync")}
                            </dt>
                            <dd class="af-v2-fact-value">
                                {move || {
                                    let (label, tone) =
                                        service_state_v2_meta(&service_state("af-certbot-sync"));
                                    view! {
                                        <span class="af-v2-status" data-tone=tone>
                                            <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                            {tt(context, label)}
                                        </span>
                                    }
                                }}
                            </dd>
                        </div>
                    </dl>
                </div>

                <details class="af-v2-disclosure af-net-disclosure">
                    <summary>
                        <Icon name=IconName::ChevronRight class="af-v2-disclosure-chevron" />
                        <span>{move || tt(context, "How external access works")}</span>
                    </summary>
                    <p class="af-net-disclosure-body">
                        {move || {
                            tt(
                                context,
                                "Saving ingress synchronizes Apache2, LAN split-horizon DNS, and VPN DNS providers. TLS-enabled apps trigger Let's Encrypt SAN synchronization. Certificate issuance and resolver readiness are not reported by this API.",
                            )
                        }}
                    </p>
                </details>
            </section>

            <Show when=move || !can_read_settings.get()>
                <div role="status" class="af-v2-callout" data-tone="warn">
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-body">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Settings, false)
                                    .unwrap_or_default()
                            }}
                        </p>
                    </div>
                </div>
            </Show>
            <Show when=move || base_domain.get().is_some_and(|domain| domain.is_empty())>
                <div role="status" class="af-v2-callout" data-tone="warn">
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-body">
                            {move || tt(context, "Settings.ingressNoBaseDomain")}
                        </p>
                    </div>
                </div>
            </Show>
            <Show when=move || !can_read_services.get()>
                <div role="status" class="af-v2-callout" data-tone="warn">
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-body">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Services, false)
                                    .unwrap_or_default()
                            }}
                        </p>
                    </div>
                </div>
            </Show>

            <ResourceFeedback resource=settings />
            <ResourceFeedback resource=services />
            <ResourceFeedback resource=configs />

            <Show when=move || focused_app.get().is_some()>
                <div class="af-v2-callout" data-tone="info">
                    <Icon name=IconName::Filter />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || {
                                focused_app
                                    .get()
                                    .map(|app| {
                                        tt_with(context, "Focused application: {app}", &[("app", &app)])
                                    })
                                    .unwrap_or_default()
                            }}
                        </p>
                    </div>
                    <div class="af-v2-callout-actions">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--xs"
                            on:click=move |_| focused_app.set(None)
                        >
                            {move || tt(context, "Show all applications")}
                        </button>
                    </div>
                </div>
            </Show>

            <section class="af-v2-section min-w-0 max-w-full">
                <div class="af-v2-section-head">
                    <h3>{move || tt(context, "Applications")}</h3>
                </div>

                <Show when=move || !visible_names.with(Vec::is_empty)>
                    <div class="af-v2-panel">
                        <div
                            role="table"
                            aria-label=move || tt(context, "Application external access")
                            class="af-v2-rows af-net-ingress-table"
                        >
                            <For
                                each=move || visible_names.get()
                                key=|name| name.clone()
                                children=move |name| {
                                    let key = StoredValue::new(name.clone());
                                    let value = Memo::new(move |_| {
                                        parsed_configs.with(|(_, by_name)| {
                                            key.with_value(|k| by_name.get(k).cloned())
                                                .unwrap_or(Value::Null)
                                        })
                                    });
                                    view! { <IngressRow name value configs /> }
                                }
                            />
                        </div>
                    </div>
                </Show>

                <Show when=move || {
                    focused_app.get().is_some_and(|target| {
                        !configs.loading.get()
                            && parsed_configs.with(|(rows, _)| {
                                rows.iter().any(|v| !text(v, "appName").is_empty())
                                    && filter_ingress_names(rows, Some(&target)).is_empty()
                            })
                    })
                }>
                    <div class="af-v2-panel af-v2-empty">
                        <p role="status" class="text-sm text-[var(--af-fg-muted)]">
                            {move || {
                                focused_app
                                    .get()
                                    .map(|app| {
                                        tt_with(
                                            context,
                                            "No external access entry found for {app}",
                                            &[("app", &app)],
                                        )
                                    })
                                    .unwrap_or_default()
                            }}
                        </p>
                    </div>
                </Show>

                <Show when=move || {
                    !configs.loading.get()
                        && configs.data.get()["configs"]
                            .as_array()
                            .is_some_and(Vec::is_empty)
                }>
                    <div class="af-v2-panel af-v2-empty">
                        <EmptyState
                            title="No ingress configurations"
                            description="Install an application to configure its external access."
                        />
                    </div>
                </Show>
            </section>
        </div>
    }
}

#[component]
pub(super) fn IngressRow(name: String, value: Memo<Value>, configs: ApiResource) -> impl IntoView {
    let context = app();
    let name = StoredValue::new(name);
    let draft: JsonDraft = RwSignal::new(FormDraft::new(ingress_form(&value.get_untracked())));
    let write = IngressWrite::new(context);
    let busy = write.busy;
    let access_switch_ref = NodeRef::<leptos::html::Input>::new();
    let focus_access_switch = move || {
        if let Some(el) = access_switch_ref.get_untracked() {
            let _ = el.focus();
        }
    };
    Effect::new(move |_| draft.update(|d| d.apply_server_refresh(ingress_form(&value.get()))));
    let save = Callback::new(move |origin: Option<web_sys::Element>| {
        if busy.get_untracked() || !context.can_write_area_untracked(PeerArea::Network) {
            return;
        }
        let sent = draft_value(draft);
        let domain = text(&sent, "publicDomain").trim().to_string();
        if (sent["externalAccessEnabled"] == true || !domain.is_empty()) && !valid_domain(&domain) {
            context.toast(
                tt(context, "External access requires a valid public domain"),
                true,
            );
            return;
        }
        let mut payload = sent.clone();
        payload["publicDomain"] = json!(domain);
        let app = name.get_value();
        let (guard, is_current) = write.begin(context);
        spawn_local(async move {
            let _guard = guard;
            if !is_current() {
                return;
            }
            let result = ApiClient
                .put(
                    &format!("/api/v1/admin/ingress/apps/{}", encode(&app)),
                    Some(&payload),
                )
                .await;
            if !is_current() {
                return;
            }
            match result {
                Ok(value) => {
                    let saved = if value["config"].is_object() {
                        ingress_form(&value["config"])
                    } else {
                        payload
                    };
                    if draft.with_untracked(|d| d.value().ok().as_ref() == Some(&sent))
                        && save_may_move_focus(origin.as_ref())
                    {
                        focus_access_switch();
                    }
                    draft.update(|d| {
                        let _ = d.acknowledge_saved(&sent, saved);
                    });
                    configs.refresh();
                    context.toast(tt(context, "External access saved"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });
    view! {
        <div role="row" class="af-net-ingress-row min-w-0">
            <div role="cell" class="af-net-ingress-identity min-w-0">
                <div class="af-net-ingress-title-row">
                    <h4 class="af-v2-row-title break-all">{name.get_value()}</h4>
                    {move || {
                        if value.with(|v| v["externalAccessEnabled"].as_bool() == Some(true)) {
                            view! {
                                <span class="af-v2-chip" data-tone="ok">
                                    <span class="af-v2-dot" data-tone="ok" aria-hidden="true"></span>
                                    {tt(context, "Public")}
                                </span>
                            }
                            .into_any()
                        } else {
                            view! {
                                <span class="af-v2-chip">
                                    {tt(context, "LAN only")}
                                </span>
                            }
                            .into_any()
                        }
                    }}
                    <Show when=move || value.with(|v| v["tlsEnabled"].as_bool() == Some(true))>
                        <span class="af-v2-chip">{move || tt(context, "TLS")}</span>
                    </Show>
                </div>
                <p class="af-net-ingress-meta break-all">
                    {move || {
                        let app_name = name.get_value();
                        let host = format!("{app_name}.aether.local");
                        let full = tt_with(
                            context,
                            "LAN: {app}.aether.local",
                            &[("app", &app_name)],
                        );
                        render_with_mono_token(full, host)
                    }}
                </p>
                <p class="af-net-ingress-meta break-all">
                    {move || {
                        value.with(|v| {
                            let port = fmt_or_dash(&text(v, "listenPort"));
                            let binding = format!("127.0.0.1:{port}");
                            let full = tt_with(
                                context,
                                "Host binding 127.0.0.1:{port}",
                                &[("port", &port)],
                            );
                            render_with_mono_token(full, binding)
                        })
                    }}
                </p>
            </div>
            <div role="cell" class="af-net-ingress-domain min-w-0">
                <DraftInput
                    draft
                    field="publicDomain"
                    label="Public domain"
                    placeholder="Not published"
                />
            </div>
            <div role="cell" class="af-net-ingress-toggles min-w-0">
                <label class="af-net-switch-row">
                    <span class="af-net-switch-label">
                        {move || tt(context, "Enable external access")}
                    </span>
                    <input
                        node_ref=access_switch_ref
                        type="checkbox"
                        role="switch"
                        class="af-v2-switch"
                        aria-checked=move || {
                            draft_value(draft)["externalAccessEnabled"]
                                .as_bool()
                                .unwrap_or(false)
                                .to_string()
                        }
                        prop:checked=move || {
                            draft_value(draft)["externalAccessEnabled"]
                                .as_bool()
                                .unwrap_or(false)
                        }
                        on:change=move |event| {
                            context.haptic(6);
                            edit(
                                draft,
                                "externalAccessEnabled",
                                json!(event_target_checked(&event)),
                            );
                        }
                    />
                </label>
                <label class="af-net-switch-row">
                    <span class="af-net-switch-label">
                        {move || tt(context, "Enable automatic TLS")}
                    </span>
                    <input
                        type="checkbox"
                        role="switch"
                        class="af-v2-switch"
                        aria-checked=move || {
                            draft_value(draft)["tlsEnabled"]
                                .as_bool()
                                .unwrap_or(false)
                                .to_string()
                        }
                        prop:checked=move || {
                            draft_value(draft)["tlsEnabled"]
                                .as_bool()
                                .unwrap_or(false)
                        }
                        on:change=move |event| {
                            context.haptic(6);
                            edit(draft, "tlsEnabled", json!(event_target_checked(&event)));
                        }
                    />
                </label>
            </div>
            <div role="cell" class="af-net-ingress-save min-w-0">
                <div class="af-actions">
                    <Show when=move || draft.with(FormDraft::is_dirty)>
                        <button
                            type="button"
                            class="af-btn"
                            data-tone="accent"
                            disabled=move || {
                                busy.get()
                                    || !context.can_write_area(crate::state::PeerArea::Network)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Network, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| save.run(focused_element())
                        >
                            {move || {
                                if busy.get() {
                                    tt(context, "Common.saving")
                                } else {
                                    tt(context, "Save external access")
                                }
                            }}
                        </button>
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                focus_access_switch();
                                draft.update(FormDraft::reset);
                            }
                        >
                            {move || tt(context, "Common.discardChanges")}
                        </button>
                    </Show>
                    <span
                        role="status"
                        class=move || {
                            if draft.with(FormDraft::is_dirty) {
                                "af-net-draft-status af-net-draft-status--dirty"
                            } else {
                                "af-net-draft-status"
                            }
                        }
                    >
                        {move || {
                            if draft.with(FormDraft::is_dirty) {
                                tt(context, "Common.unsavedChanges")
                            } else {
                                tt(context, "Common.upToDate")
                            }
                        }}
                    </span>
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_mono_token_preserves_localized_prose_around_host_or_binding() {
        assert_eq!(
            split_mono_token("LAN: jellyfin.aether.local", "jellyfin.aether.local"),
            Some(("LAN: ", ""))
        );
        assert_eq!(
            split_mono_token("Host binding 127.0.0.1:8096", "127.0.0.1:8096"),
            Some(("Host binding ", ""))
        );
        assert_eq!(
            split_mono_token(
                "<app>.atlas.example.com (public)",
                "<app>.atlas.example.com"
            ),
            Some(("", " (public)"))
        );
        assert_eq!(
            split_mono_token("Lokales Netz: sonarr.aether.local", "sonarr.aether.local"),
            Some(("Lokales Netz: ", ""))
        );
        assert_eq!(split_mono_token("LAN: foo", ""), None);
    }

    #[test]
    fn filters_ingress_rows_by_targeted_application_case_insensitively() {
        let rows = [
            json!({ "appName": "sonarr" }),
            json!({ "appName": "radarr" }),
        ];
        assert_eq!(filter_ingress_names(&rows, None), vec!["sonarr", "radarr"]);
        assert_eq!(filter_ingress_names(&rows, Some("Sonarr")), vec!["sonarr"]);
        assert_eq!(
            filter_ingress_names(&rows, Some("   ")),
            vec!["sonarr", "radarr"]
        );
        assert!(filter_ingress_names(&rows, Some("bazarr")).is_empty());
    }

    #[test]
    fn ingress_service_states_use_shared_v2_meta() {
        assert_eq!(service_state_v2_meta("active"), ("Active", "ok"));
        assert_eq!(service_state_v2_meta("running"), ("Active", "ok"));
        assert_eq!(service_state_v2_meta("activating"), ("Starting", "warn"));
        assert_eq!(service_state_v2_meta("reloading"), ("Starting", "warn"));
        assert_eq!(service_state_v2_meta("inactive"), ("Inactive", "idle"));
        assert_eq!(service_state_v2_meta("stopped"), ("Inactive", "idle"));
        assert_eq!(service_state_v2_meta("failed"), ("Failed", "bad"));
        assert_eq!(service_state_v2_meta("error"), ("Failed", "bad"));
        assert_eq!(
            service_state_v2_meta("not_installed"),
            ("Not installed", "idle")
        );
        assert_eq!(
            service_state_v2_meta("not-found"),
            ("Not installed", "idle")
        );
        assert_eq!(service_state_v2_meta(""), ("Unknown", "idle"));
        assert_eq!(service_state_v2_meta("unexpected"), ("Unknown", "idle"));
    }
}
