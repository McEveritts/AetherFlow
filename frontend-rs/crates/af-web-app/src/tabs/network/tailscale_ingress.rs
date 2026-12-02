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
    json!({
        "publicDomain": config.public_domain,
        "externalAccessEnabled": config.external_access_enabled,
        "tlsEnabled": config.tls_enabled
    })
}

pub(super) fn ingress_service_meta(state: &str) -> (&'static str, &'static str) {
    let normalized = match state.trim().to_ascii_lowercase().as_str() {
        "running" => "active",
        "stopped" => "inactive",
        "error" => "failed",
        _ => state,
    };
    service_state_meta(normalized)
}

pub(super) fn ingress_access_tag(value: &Value) -> (&'static str, &'static str) {
    if value["externalAccessEnabled"].as_bool() == Some(true) {
        ("Public", "af-status af-status-ok")
    } else {
        ("LAN only", "af-tag")
    }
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
        <section class="af-section min-w-0 max-w-full">
            <div class="af-section-head">
                <h2>{move || tt(context, "External access")}</h2>
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-btn"
                        data-tone="accent"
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
                        {move || tt(context, "Sync Let's Encrypt SANs")}
                    </button>
                </div>
            </div>

            <dl class="af-net-facts mb-4">
                <div class="min-w-0">
                    <dt class="af-caps">{move || tt(context, "Base domain")}</dt>
                    <dd class="af-net-base-domain-dd mt-1 min-w-0">
                        <span
                            class=move || {
                                if base_domain.get().is_some_and(|domain| !domain.is_empty()) {
                                    "text-sm font-mono break-all"
                                } else {
                                    "text-sm"
                                }
                            }
                            data-testid="ingress-base-domain"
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
                            class="af-btn af-flush-start af-net-inline-btn"
                            data-tone="accent"
                            on:click=move |_| {
                                context
                                    .navigate_to_subtab(crate::state::TabId::Settings, "general")
                            }
                        >
                            {move || tt(context, "Settings.changeInSettings")}
                        </button>
                    </dd>
                </div>
                <div class="min-w-0">
                    <dt class="af-caps">{move || tt(context, "Routing")}</dt>
                    <dd class="af-net-routing-dd text-sm text-[var(--af-fg-secondary)] mt-1">
                        <span class="af-net-sub-line">
                            {move || {
                                base_domain
                                    .get()
                                    .filter(|domain| !domain.is_empty())
                                    .map(|domain| {
                                        view! {
                                            <span class="af-net-sub-seg">
                                                {tt_with(
                                                    context,
                                                    "<app>.{domain} public",
                                                    &[("domain", &domain)],
                                                )}
                                            </span>
                                        }
                                    })
                            }}
                            <span class="af-net-sub-seg">
                                {move || tt(context, "<app>.aether.local LAN")}
                            </span>
                        </span>
                    </dd>
                </div>
                <div class="min-w-0">
                    <dt class="af-caps">{move || tt(context, "Apache2 gateway")}</dt>
                    <dd class="mt-1">
                        {move || {
                            let (label, tone_cls) = ingress_service_meta(&service_state("apache2"));
                            view! { <span class=tone_cls>{tt(context, label)}</span> }
                        }}
                    </dd>
                </div>
                <div class="min-w-0">
                    <dt class="af-caps">{move || tt(context, "af-certbot-sync")}</dt>
                    <dd class="mt-1">
                        {move || {
                            let (label, tone_cls) =
                                ingress_service_meta(&service_state("af-certbot-sync"));
                            view! { <span class=tone_cls>{tt(context, label)}</span> }
                        }}
                    </dd>
                </div>
            </dl>

            <Show when=move || !can_read_settings.get()>
                <p role="status" class="af-notice af-notice-warn text-xs mb-3">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Settings, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <Show when=move || base_domain.get().is_some_and(|domain| domain.is_empty())>
                <p role="status" class="af-notice af-notice-warn text-sm mb-3">
                    {move || tt(context, "Settings.ingressNoBaseDomain")}
                </p>
            </Show>
            <Show when=move || !can_read_services.get()>
                <p role="status" class="af-notice af-notice-warn text-xs mb-3">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Services, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>

            <details class="mb-4">
                <summary class="af-disclosure">
                    {move || tt(context, "How external access works")}
                </summary>
                <p class="text-sm text-[var(--af-fg-muted)] mt-2 max-w-[76ch]">
                    {move || {
                        tt(
                            context,
                            "Saving ingress synchronizes Apache2, LAN split-horizon DNS, and VPN DNS providers. TLS-enabled apps trigger Let's Encrypt SAN synchronization. Certificate issuance and resolver readiness are not reported by this API.",
                        )
                    }}
                </p>
            </details>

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
                        class="af-btn af-flush-end"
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
                <p role="status" class="text-sm text-[var(--af-fg-muted)] mt-4">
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
                    && configs.data.get()["configs"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
            }>
                <EmptyState
                    title="No ingress configurations"
                    description="Install an application to configure its external access."
                />
            </Show>
        </section>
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
        <div role="row" class="af-net-ingress-row py-4 min-w-0">
            <div role="cell" class="af-net-ingress-identity min-w-0 space-y-1">
                <div class="flex flex-wrap items-center gap-x-2.5 gap-y-1 min-w-0">
                    <h3 class="af-item-title break-all">{name.get_value()}</h3>
                    <span class=move || value.with(|v| ingress_access_tag(v).1)>
                        {move || value.with(|v| tt(context, ingress_access_tag(v).0))}
                    </span>
                    <Show when=move || value.with(|v| v["tlsEnabled"].as_bool() == Some(true))>
                        <span class="af-tag">{move || tt(context, "TLS")}</span>
                    </Show>
                </div>
                <p class="text-xs font-mono text-[var(--af-fg-muted)] break-all">
                    {move || {
                        tt_with(
                            context,
                            "LAN: {app}.aether.local",
                            &[("app", &name.get_value())],
                        )
                    }}
                </p>
                <p class="text-xs font-mono text-[var(--af-fg-muted)] break-all">
                    {move || {
                        value.with(|v| {
                            tt_with(
                                context,
                                "Host binding 127.0.0.1:{port}",
                                &[("port", &fmt_or_dash(&text(v, "listenPort")))],
                            )
                        })
                    }}
                </p>
            </div>
            <div role="cell" class="af-net-ingress-domain min-w-0">
                <DraftInput draft field="publicDomain" label="Public domain" />
            </div>
            <div role="cell" class="af-net-ingress-toggles min-w-0">
                <DraftCheck draft field="externalAccessEnabled" label="Enable external access" />
                <DraftCheck draft field="tlsEnabled" label="Enable automatic TLS" />
            </div>
            <div role="cell" class="af-net-ingress-save min-w-0">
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
    fn ingress_service_meta_maps_systemd_and_service_states() {
        assert_eq!(
            ingress_service_meta("active"),
            ("Active", "af-status af-status-ok")
        );
        assert_eq!(
            ingress_service_meta("running"),
            ("Active", "af-status af-status-ok")
        );
        assert_eq!(
            ingress_service_meta("activating"),
            ("Starting", "af-status af-status-warn")
        );
        assert_eq!(
            ingress_service_meta("reloading"),
            ("Starting", "af-status af-status-warn")
        );
        assert_eq!(ingress_service_meta("inactive"), ("Inactive", "af-tag"));
        assert_eq!(ingress_service_meta("stopped"), ("Inactive", "af-tag"));
        assert_eq!(
            ingress_service_meta("failed"),
            ("Failed", "af-status af-status-bad")
        );
        assert_eq!(
            ingress_service_meta("error"),
            ("Failed", "af-status af-status-bad")
        );
        assert_eq!(
            ingress_service_meta("not_installed"),
            ("Not installed", "af-tag")
        );
        assert_eq!(
            ingress_service_meta("not-found"),
            ("Not installed", "af-tag")
        );
        assert_eq!(ingress_service_meta(""), ("Unknown", "af-tag"));
        assert_eq!(ingress_service_meta("unexpected"), ("Unknown", "af-tag"));
    }

    #[test]
    fn ingress_access_tag_reports_public_or_lan_only() {
        assert_eq!(
            ingress_access_tag(&json!({ "externalAccessEnabled": true })),
            ("Public", "af-status af-status-ok")
        );
        assert_eq!(
            ingress_access_tag(&json!({ "externalAccessEnabled": false })),
            ("LAN only", "af-tag")
        );
        assert_eq!(ingress_access_tag(&json!({})), ("LAN only", "af-tag"));
    }
}
