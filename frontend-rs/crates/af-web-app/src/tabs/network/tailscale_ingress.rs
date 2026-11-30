use super::*;
use crate::state::AppContext;
use crate::tabs::busy::BusyGuard;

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
    json!({"publicDomain":config.public_domain,"externalAccessEnabled":config.external_access_enabled,"tlsEnabled":config.tls_enabled})
}

#[component]
pub(super) fn ExternalAccessSettings() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let can_read_network = Signal::derive(move || context.can_read_area(PeerArea::Network));
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let settings = use_api_when(can_read_settings, "/api/v1/auth/settings".to_string());
    let configs = use_api_when(
        can_read_network,
        "/api/v1/admin/ingress/configs".to_string(),
    );
    let services = use_api_when(can_read_services, "/api/v1/admin/services".to_string());
    poll_resource_when(configs, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Network)
    });
    poll_resource_when(services, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Services)
    });
    let sync = IngressWrite::new(context);
    let focused_app = RwSignal::new(
        context
            .take_pending_subtab(crate::state::TabId::Network)
            .and_then(normalize_ingress_target),
    );
    Effect::new(move |_| {
        context.pending_subtab.track();
        if let Some(target) = context.take_pending_subtab(crate::state::TabId::Network) {
            focused_app.set(normalize_ingress_target(target));
        }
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
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Not reported".into())
    };
    view! {
        <Section title="Automatic subdomain ingress & TLS">
            <div class="grid lg:grid-cols-2 gap-x-10 gap-y-6">
                <div class="space-y-3 min-w-0">
                    <div class="min-w-0">
                        <p class="af-caps">{move || tt(context, "Server base domain")}</p>
                        <p class="text-sm font-mono break-all mt-1" data-testid="ingress-base-domain">
                            {move || {
                                base_domain
                                    .get()
                                    .filter(|domain| !domain.is_empty())
                                    .unwrap_or_else(|| "—".into())
                            }}
                        </p>
                    </div>
                    <Show when=move || !can_read_settings.get()>
                        <p role="status" class="af-notice af-notice-warn text-xs">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Settings, false)
                                    .unwrap_or_default()
                            }}
                        </p>
                    </Show>
                    <Show when=move || base_domain.get().is_some_and(|domain| domain.is_empty())>
                        <p role="status" class="af-notice af-notice-warn text-sm">
                            {move || tt(context, "Settings.ingressNoBaseDomain")}
                        </p>
                    </Show>
                    <Show when=move || base_domain.get().is_some_and(|domain| !domain.is_empty())>
                        <p class="text-sm text-[var(--af-fg-muted)] break-words">
                            {move || {
                                tt_with(
                                    context,
                                    "Public routing: <app>.{domain} · LAN routing: <app>.aether.local",
                                    &[("domain", &base_domain.get().unwrap_or_default())],
                                )
                            }}
                        </p>
                    </Show>
                    <button
                        type="button"
                        class="af-btn af-flush-start"
                        data-tone="accent"
                        on:click=move |_| {
                            context.navigate_to_subtab(crate::state::TabId::Settings, "general")
                        }
                    >
                        {move || tt(context, "Settings.changeInSettings")}
                    </button>
                </div>
                <div class="text-sm space-y-3">
                    <p>
                        {move || {
                            tt_with(context, "Apache2 gateway: {gateway} · af-certbot-sync: {certbot}", &[("gateway", &(tt(context, &(service_state("apache2")).to_string())).to_string()), ("certbot", &(tt(context, &(service_state("af-certbot-sync")).to_string())).to_string())])
                        }}
                    </p>
                    <Show when=move || !can_read_services.get()>
                        <p role="status" class="text-xs text-amber-300">
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Services, false)
                                    .unwrap_or_default()
                            }}
                        </p>
                    </Show>
                    <p class="text-slate-400">
                        {move || tt(
                            context,
                            "Saving ingress synchronizes Apache2, LAN split-horizon DNS, and VPN DNS providers. TLS-enabled apps trigger Let's Encrypt SAN synchronization. Certificate issuance and resolver readiness are not reported by this API.",
                        )}
                    </p>
                    <button
                        type="button"
                        class="af-btn af-flush-start"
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
                                        return Err("Server changed; request cancelled".to_string());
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
                                            &format!("/api/v1/admin/ingress/apps/{}", encode(&name)),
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
                                        context
                                            .toast(
                                                tt(context, "Let's Encrypt SAN synchronization requested"),
                                                false,
                                            );
                                    }
                                    Err(error) => context.toast(tt(context, &error), true),
                                }
                            });
                        }
                    >
                        {move || tt(context, "Sync Let's Encrypt SANs")}
                    </button>
                </div>
            </div>
            <ResourceFeedback resource=settings />
            <ResourceFeedback resource=services />
            <ResourceFeedback resource=configs />
            <Show when=move || focused_app.get().is_some()>
                <div class="af-notice af-notice-info mt-4 flex flex-wrap items-center justify-between gap-3 text-sm">
                    <span>
                        {move || {
                            focused_app
                                .get()
                                .map(|app| {
                                    tt_with(context, "Focused application: {app}", &[("app", &app)])
                                })
                                .unwrap_or_default()
                        }}
                    </span>
                    <button
                        type="button"
                        class="af-btn"
                        on:click=move |_| focused_app.set(None)
                    >
                        {move || tt(context, "Show all applications")}
                    </button>
                </div>
            </Show>
            <Show when=move || {
                let rows = ingress_rows(&configs.data.get());
                let focused = focused_app.get();
                !filter_ingress_names(&rows, focused.as_deref()).is_empty()
            }>
            <div
                role="table"
                aria-label=move || tt(context, "Application external access")
                class="divide-y divide-[var(--af-rule-soft)] mt-5"
            >
                <For
                    each=move || {
                        let rows = ingress_rows(&configs.data.get());
                        let focused = focused_app.get();
                        filter_ingress_names(&rows, focused.as_deref())
                    }
                    key=|name| name.clone()
                    children=move |name| {
                        let key = StoredValue::new(name.clone());
                        let value = Signal::derive(move || {
                            ingress_rows(&configs.data.get())
                                .into_iter()
                                .find(|v| text(v, "appName") == key.get_value())
                                .unwrap_or(Value::Null)
                        });
                        view! { <IngressRow name value configs /> }
                    }
                />
            </div>
            </Show>
            <Show when=move || {
                let rows = ingress_rows(&configs.data.get());
                focused_app.get().is_some_and(|target| {
                    !configs.loading.get()
                        && rows.iter().any(|v| !text(v, "appName").is_empty())
                        && filter_ingress_names(&rows, Some(&target)).is_empty()
                })
            }>
                <p role="status" class="text-sm text-slate-400 mt-4">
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
            </Show>
            <Show when=move || {
                !configs.loading.get()
                    && configs.data.get()["configs"].as_array().is_some_and(Vec::is_empty)
            }>
                <EmptyState
                    title="No ingress configurations"
                    description="Install an application to configure its external access."
                />
            </Show>
        </Section>
    }
}
#[component]
pub(super) fn IngressRow(
    name: String,
    value: Signal<Value>,
    configs: ApiResource,
) -> impl IntoView {
    let context = app();
    let name = StoredValue::new(name);
    let draft: JsonDraft = RwSignal::new(FormDraft::new(ingress_form(&value.get_untracked())));
    let write = IngressWrite::new(context);
    let busy = write.busy;
    Effect::new(move |_| draft.update(|d| d.apply_server_refresh(ingress_form(&value.get()))));
    let save = Callback::new(move |()| {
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
        <div role="row" class="py-5 grid lg:grid-cols-2 gap-x-10 gap-y-5 min-w-0">
            <div role="cell" class="space-y-3">
                <h3 class="af-item-title break-all">{name.get_value()}</h3>
                <p class="text-xs text-slate-400">
                    {move || tt_with(context, "LAN: {app}.aether.local", &[("app", &(name.get_value()).to_string())])}
                </p>
                <DraftInput draft field="publicDomain" label="Public domain" />
                <p class="text-xs text-slate-400">
                    {move || {
                        value
                            .with(|v| {
                                tt_with(context, "Host binding: 127.0.0.1:{port} · TLS configured: {tls}", &[("port", &fmt_or_dash(&text(v, "listenPort"))), ("tls", &yes_no(context, &v["tlsEnabled"]))])
                            })
                    }}
                </p>
            </div>
            <div role="cell">
                <DraftCheck draft field="externalAccessEnabled" label="Enable external access" />
                <DraftCheck draft field="tlsEnabled" label="Enable automatic TLS" />
                <DraftButtons
                    draft
                    busy
                    on_save=save
                    label="Save external access"
                    quiet=true
                    disabled=Signal::derive(move || {
                        !context.can_write_area(crate::state::PeerArea::Network)
                    })
                    title=Signal::derive(move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Network, true)
                            .unwrap_or_default()
                    })
                />
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_ingress_rows_by_targeted_application_case_insensitively() {
        let rows = vec![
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
}
