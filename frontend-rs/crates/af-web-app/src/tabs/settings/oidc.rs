use super::*;
use crate::tabs::l10n::EmptyState;
use af_web_ui::{ActionMenu, Badge};

mod presets;
use presets::*;

const CLIENTS_PATH: &str = "/api/v1/admin/oidc/clients";

/// The two client types, explained in plain language.
fn client_type_choices() -> Vec<RadioChoice> {
    vec![
        (
            "confidential",
            "SettingsOidc.confidential",
            "SettingsOidc.confidentialHint",
        ),
        ("public", "SettingsOidc.public", "SettingsOidc.publicHint"),
    ]
}

fn client_type_key(public: bool) -> &'static str {
    if public {
        "SettingsOidc.public"
    } else {
        "SettingsOidc.confidential"
    }
}

/// The facts under a connected app's name, joined from the parts that exist.
fn client_facts(context: crate::state::AppContext, client: &Value) -> String {
    let mut facts = Vec::new();
    if let Some(uris) = client["redirect_uris"].as_array() {
        facts.push(tt_with(
            context,
            "SettingsOidc.redirectCount",
            &[("count", &uris.len().to_string())],
        ));
    }
    if let Some(created) = client["created_at"].as_str().filter(|raw| !raw.is_empty()) {
        facts.push(tt_with(
            context,
            "SettingsOidc.createdAt",
            &[("time", &crate::tabs::l10n::fmt_time(context, created))],
        ));
    }
    facts.join(" · ")
}

fn stored_redirects(client: &Value) -> String {
    client["redirect_uris"]
        .as_array()
        .map(|uris| {
            uris.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn joined_strings(value: &Value, separator: &str) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(separator)
        })
        .unwrap_or_default()
}

/// The translation of a refusal from the client administration routes.
fn client_error(context: crate::state::AppContext, code: Option<&str>, message: &str) -> String {
    match code {
        Some("PUBLIC_CLIENT") => tt(context, "SettingsOidc.errorPublicClient"),
        _ => tt(context, message),
    }
}

/// Name and redirect URIs, validated as they are typed.
#[component]
fn ClientFields(
    name: RwSignal<String>,
    redirects: RwSignal<String>,
    #[prop(into)] disabled: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let hint_id = next_setting_id("redirect-hint");
    let error_id = next_setting_id("redirect-errors");
    let described = format!("{hint_id} {error_id}");
    let problems = Memo::new(move |_| redirects.with(|text| redirect_problems(text)));
    view! {
        <label class="block min-w-0">
            <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                {move || tt(context, "SettingsOidc.appName")}
            </span>
            <input
                class="af-input w-full min-w-0"
                type="text"
                autocomplete="off"
                required
                disabled=move || disabled.get()
                prop:value=move || name.get()
                on:input=move |event| name.set(event_target_value(&event))
            />
        </label>
        <div class="min-w-0">
            <label class="block min-w-0">
                <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                    {move || tt(context, "SettingsOidc.redirectUris")}
                </span>
                <textarea
                    class="af-input w-full min-w-0 font-mono text-sm"
                    rows="3"
                    spellcheck="false"
                    autocomplete="off"
                    required
                    aria-describedby=described
                    aria-invalid=move || (!problems.with(Vec::is_empty)).to_string()
                    disabled=move || disabled.get()
                    prop:value=move || redirects.get()
                    on:input=move |event| redirects.set(event_target_value(&event))
                ></textarea>
            </label>
            <p class="text-xs text-[var(--af-fg-muted)] mt-1" id=hint_id>
                {move || tt(context, "SettingsOidc.redirectHint")}
            </p>
            <ul class="text-xs mt-1" id=error_id aria-live="polite" data-testid="oidc-redirect-errors">
                {move || {
                    problems
                        .get()
                        .into_iter()
                        .map(|(line, problem)| {
                            let reason = tt(context, problem.key());
                            view! {
                                <li class="text-[var(--af-status-bad)] break-words">
                                    {tt_with(
                                        context,
                                        "SettingsOidc.uriLine",
                                        &[("line", &line.to_string()), ("reason", &reason)],
                                    )}
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </div>
    }
}

/// The credentials of a new or rotated app. The secret is not stored anywhere
/// else, so this is the only time it can be read.
#[component]
fn ClientCredentials(secret: RwSignal<Value>, provider: ApiResource) -> impl IntoView {
    let context = app();
    let client_id = Signal::derive(move || secret.with(|value| text(value, "client_id")));
    let client_secret = Signal::derive(move || secret.with(|value| text(value, "client_secret")));
    let issuer = Signal::derive(move || provider.data.with(|value| text(value, "issuer")));
    let block = Signal::derive(move || {
        config_block(
            &issuer.get(),
            &provider.data.with(|value| text(value, "discoveryUrl")),
            &client_id.get(),
            &client_secret.get(),
        )
    });
    let has_secret = Memo::new(move |_| !client_secret.with(String::is_empty));
    view! {
        <div class="space-y-4 min-w-0" data-testid="oidc-credentials">
            <p class="af-notice af-notice-warn text-sm">
                {move || {
                    if has_secret.get() {
                        tt(context, "SettingsOidc.secretOnce")
                    } else {
                        tt(context, "SettingsOidc.publicNoSecret")
                    }
                }}
            </p>
            <CopyField label="Client ID" value=client_id testid="oidc-client-id" />
            <Show when=move || has_secret.get()>
                <CopyField label="Client secret" value=client_secret testid="oidc-client-secret" />
            </Show>
            <CopyField label="SettingsOidc.issuer" value=issuer />
            <div class="min-w-0">
                <p class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                    {move || tt(context, "SettingsOidc.configBlock")}
                </p>
                <pre class="af-code font-mono text-xs p-3 overflow-x-auto" data-testid="oidc-config-block">
                    {move || block.get()}
                </pre>
                <div class="af-actions mt-2">
                    <button
                        type="button"
                        class="af-btn"
                        on:click=move |_| copy_to_clipboard(context, block.get_untracked())
                    >
                        {move || tt(context, "SettingsOidc.copyConfig")}
                    </button>
                    <button
                        type="button"
                        class="af-btn"
                        on:click=move |_| {
                            let content = secret.get_untracked().to_string();
                            if let Err(error) = download_text(
                                &content,
                                "aetherflow-oidc-client.json",
                                "application/json",
                            ) {
                                context.toast(tt(context, &error), true);
                            }
                        }
                    >
                        {move || tt(context, "Download credentials")}
                    </button>
                </div>
            </div>
        </div>
    }
}

/// The server withholds its addresses when the request cannot name it, as over a
/// peer connection without a configured public URL.
fn issuer_unavailable(provider: &Value) -> bool {
    provider["issuerUnavailableReason"].is_string()
}

/// What other apps need to know about AetherFlow as their identity provider.
#[component]
fn IdentityProvider(provider: ApiResource) -> impl IntoView {
    let context = app();
    let field = move |key: &'static str| {
        Signal::derive(move || provider.data.with(|value| text(value, key)))
    };
    let list = move |key: &'static str, separator: &'static str| {
        Signal::derive(move || {
            provider
                .data
                .with(|value| joined_strings(&value[key], separator))
        })
    };
    let addressed = Memo::new(move |_| !provider.data.with(issuer_unavailable));
    view! {
        <Section title=Signal::derive(move || tt(context, "SettingsOidc.providerTitle"))>
            <ResourceFeedback resource=provider />
            <div class="space-y-4 min-w-0">
                <Show
                    when=move || addressed.get()
                    fallback=move || {
                        view! {
                            <p
                                role="status"
                                class="af-notice af-notice-warn text-sm"
                                data-testid="oidc-issuer-unavailable"
                            >
                                {move || tt(context, "SettingsOidc.issuerUnavailable")}
                            </p>
                        }
                    }
                >
                    <CopyField
                        label="SettingsOidc.issuer"
                        value=field("issuer")
                        testid="oidc-issuer"
                    />
                    <CopyField
                        label="SettingsOidc.discoveryUrl"
                        value=field("discoveryUrl")
                        testid="oidc-discovery-url"
                    />
                </Show>
                <details class="af-disclosure-group" data-testid="oidc-endpoints">
                    <summary class="af-disclosure">
                        {move || tt(context, "SettingsOidc.endpoints")}
                    </summary>
                    <div class="space-y-4 pt-3 min-w-0">
                        <Show when=move || addressed.get()>
                            <CopyField
                                label="SettingsOidc.authorizationEndpoint"
                                value=field("authorizationEndpoint")
                            />
                            <CopyField label="SettingsOidc.tokenEndpoint" value=field("tokenEndpoint") />
                            <CopyField
                                label="SettingsOidc.userinfoEndpoint"
                                value=field("userinfoEndpoint")
                            />
                            <CopyField label="SettingsOidc.jwksUri" value=field("jwksUri") />
                            <CopyField
                                label="SettingsOidc.revocationEndpoint"
                                value=field("revocationEndpoint")
                            />
                            <CopyField
                                label="SettingsOidc.introspectionEndpoint"
                                value=field("introspectionEndpoint")
                            />
                            <CopyField
                                label="SettingsOidc.deviceEndpoint"
                                value=field("deviceAuthorizationEndpoint")
                            />
                        </Show>
                        <CopyField label="SettingsOidc.scopes" value=list("scopes", " ") />
                        <CopyField label="SettingsOidc.grantTypes" value=list("grantTypes", ", ") />
                        <CopyField label="SettingsOidc.pkce" value=list("pkce", ", ") />
                        <CopyField label="SettingsOidc.signingAlg" value=field("signingAlg") />
                    </div>
                </details>
            </div>
        </Section>
    }
}

/// Google sign-in on AetherFlow's own login page. It is configured on the host
/// and shown here read-only.
#[component]
fn GoogleSignIn(provider: ApiResource) -> impl IntoView {
    let context = app();
    let known = Memo::new(move |_| {
        provider
            .data
            .with(|value| value["googleLogin"]["configured"].as_bool())
    });
    let redirect = Signal::derive(move || {
        provider
            .data
            .with(|value| text(&value["googleLogin"], "redirectUri"))
    });
    view! {
        <Section title=Signal::derive(move || tt(context, "SettingsOidc.googleTitle"))>
            <div class="space-y-3 min-w-0" data-testid="oidc-google">
                {move || {
                    known
                        .get()
                        .map(|configured| {
                            view! {
                                <p>
                                    <Badge
                                        label=Signal::derive(move || {
                                            tt(
                                                context,
                                                if configured {
                                                    "SettingsOidc.googleConfigured"
                                                } else {
                                                    "SettingsOidc.googleNotConfigured"
                                                },
                                            )
                                        })
                                        tone=if configured { "success" } else { "muted" }
                                    />
                                </p>
                            }
                        })
                }}
                <p class="text-sm text-[var(--af-fg-muted)]">
                    {move || tt(context, "SettingsOidc.googleIntro")}
                </p>
                <p class="text-xs font-mono text-[var(--af-fg-secondary)] break-all">
                    "GOOGLE_CLIENT_ID · GOOGLE_CLIENT_SECRET · GOOGLE_REDIRECT_URI"
                </p>
                <Show when=move || !redirect.with(String::is_empty)>
                    <CopyField label="SettingsOidc.googleRedirect" value=redirect />
                </Show>
            </div>
        </Section>
    }
}

#[component]
pub(super) fn OidcSettings() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let clients = use_api_when(can_read_settings, CLIENTS_PATH.to_string());
    let provider = use_api_when(can_read_settings, "/api/v1/admin/oidc/provider".to_string());
    let busy = RwSignal::new(false);
    // The add-app dialog: pick a preset, fill it in, then read the credentials.
    let add_open = RwSignal::new(false);
    let step = RwSignal::new(0u8);
    let chosen = RwSignal::new("generic");
    let name = RwSignal::new(String::new());
    let redirects = RwSignal::new(String::new());
    let kind = RwSignal::new("confidential".to_string());
    let secret = RwSignal::new(Value::Null);
    let edit_open = RwSignal::new(false);
    let edit_name = RwSignal::new(String::new());
    let edit_redirects = RwSignal::new(String::new());
    let reveal = RwSignal::new(false);
    let rotate = RwSignal::new(false);
    let remove = RwSignal::new(false);
    let selected = RwSignal::new(Value::Null);
    let close_all = move || {
        add_open.set(false);
        edit_open.set(false);
        reveal.set(false);
        rotate.set(false);
        remove.set(false);
        selected.set(Value::Null);
        secret.set(Value::Null);
    };
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        close_all();
    });
    Effect::new(move |_| {
        let shown = add_open.get() || reveal.get();
        if !shown {
            secret.set(Value::Null);
        }
    });
    // Client administration is local-only: peer grants can never register or
    // change a relying party.
    let blocked = Signal::derive(move || context.is_remote());
    let blocked_reason = Signal::derive(move || {
        if context.is_remote() {
            tt(context, "PeerSwitch.oidcRemoteReadOnly")
        } else {
            String::new()
        }
    });
    // True while a response still belongs to the screen that asked for it.
    let current = move |session: u64, server: u64, grant: u64| {
        busy.try_get_untracked().is_some()
            && context.session_epoch.try_get_untracked() == Some(session)
            && context.server_epoch.try_get_untracked() == Some(server)
            && context.area_revocation_epoch_untracked(PeerArea::Settings) == grant
    };
    let epochs = move || {
        (
            context.session_epoch.get_untracked(),
            context.server_epoch.get_untracked(),
            context.area_revocation_epoch_untracked(PeerArea::Settings),
        )
    };
    let create = move || {
        if busy.get_untracked() || context.is_remote_untracked() {
            return;
        }
        let sent_name = name.get_untracked();
        let sent_redirects = redirects.get_untracked();
        if !registration_is_valid(&sent_name, &sent_redirects) {
            return;
        }
        let payload = json!({
            "name": sent_name.trim(),
            "redirect_uris": redirect_lines(&sent_redirects),
            "public": kind.get_untracked() == "public",
        });
        let (session, server, grant) = epochs();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            let result = ApiClient.post(CLIENTS_PATH, Some(&payload)).await;
            if !current(session, server, grant) {
                return;
            }
            match result {
                Ok(value) => {
                    secret.set(value);
                    step.set(2);
                    // The secret cannot be read again, so show it even if the
                    // dialog was closed while the request was in flight.
                    add_open.set(true);
                    clients.refresh();
                }
                Err(error) => context.toast(
                    client_error(context, error.code.as_deref(), &error.message),
                    true,
                ),
            }
            busy_guard.release();
        });
    };
    let save = move || {
        if busy.get_untracked() || context.is_remote_untracked() {
            return;
        }
        let sent_name = edit_name.get_untracked();
        let sent_redirects = edit_redirects.get_untracked();
        if !registration_is_valid(&sent_name, &sent_redirects) {
            return;
        }
        let id = selected.with_untracked(|value| text(value, "id"));
        let payload = json!({
            "name": sent_name.trim(),
            "redirect_uris": redirect_lines(&sent_redirects),
        });
        let (session, server, grant) = epochs();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            let result = ApiClient
                .patch(&format!("{CLIENTS_PATH}/{}", encode(&id)), Some(&payload))
                .await;
            if !current(session, server, grant) {
                return;
            }
            match result {
                Ok(_) => {
                    edit_open.set(false);
                    clients.refresh();
                    context.toast(tt(context, "SettingsOidc.saved"), false);
                }
                Err(error) => context.toast(
                    client_error(context, error.code.as_deref(), &error.message),
                    true,
                ),
            }
            busy_guard.release();
        });
    };
    let rotate_secret = Callback::new(move |()| {
        if busy.get_untracked() || context.is_remote_untracked() {
            return;
        }
        let id = selected.with_untracked(|value| text(value, "id"));
        let (session, server, grant) = epochs();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!("{CLIENTS_PATH}/{}/rotate-secret", encode(&id)),
                    None,
                )
                .await;
            if !current(session, server, grant) {
                return;
            }
            match result {
                Ok(value) => {
                    secret.set(value);
                    reveal.set(true);
                    rotate.set(false);
                }
                Err(error) => {
                    rotate.set(false);
                    context.toast(
                        client_error(context, error.code.as_deref(), &error.message),
                        true,
                    );
                }
            }
            busy_guard.release();
        });
    });
    let delete_client = Callback::new(move |()| {
        if busy.get_untracked() || context.is_remote_untracked() {
            return;
        }
        let id = selected.with_untracked(|value| text(value, "id"));
        let (session, server, grant) = epochs();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            let result = ApiClient
                .delete(&format!("{CLIENTS_PATH}/{}", encode(&id)), None)
                .await;
            if !current(session, server, grant) {
                return;
            }
            match result {
                Ok(_) => {
                    clients.refresh();
                    remove.set(false);
                    context.toast(tt(context, "OIDC client removed"), false);
                }
                Err(error) => context.toast(
                    client_error(context, error.code.as_deref(), &error.message),
                    true,
                ),
            }
            busy_guard.release();
        });
    });
    let rows = Memo::new(move |_| {
        clients
            .data
            .with(|value| value["clients"].as_array().cloned().unwrap_or_default())
    });
    let selected_name = Signal::derive(move || selected.with(|value| text(value, "name")));
    view! {
        <div class="space-y-8 min-w-0">
            <p class="text-sm text-[var(--af-fg-muted)]">
                {move || tt(context, "SettingsOidc.intro")}
            </p>
            <Show when=move || !can_read_settings.get()>
                <p role="status" class="af-notice af-notice-warn text-xs">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Settings, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <Show when=move || context.is_remote()>
                <p
                    role="status"
                    data-testid="oidc-remote-readonly-note"
                    class="af-notice af-notice-warn text-xs"
                >
                    {move || tt(context, "PeerSwitch.oidcRemoteReadOnly")}
                </p>
            </Show>
            <IdentityProvider provider />
            <Section title=Signal::derive(move || tt(context, "SettingsOidc.appsTitle"))>
                <div class="mb-3">
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || blocked.get() || !can_read_settings.get()
                        title=move || blocked_reason.get()
                        on:click=move |_| {
                            if context.is_remote_untracked() {
                                return;
                            }
                            secret.set(Value::Null);
                            step.set(0);
                            add_open.set(true);
                        }
                    >
                        {move || tt(context, "SettingsOidc.addApp")}
                    </button>
                </div>
                <ResourceFeedback resource=clients />
                <Show when=move || {
                    clients.data.with(|value| value["clients"].is_array()) && rows.with(Vec::is_empty)
                }>
                    <EmptyState
                        title="SettingsOidc.emptyTitle"
                        description="SettingsOidc.emptyDescription"
                    />
                </Show>
                <ul class="min-w-0" aria-label=move || tt(context, "SettingsOidc.appsTitle")>
                    {move || {
                        rows.get()
                            .into_iter()
                            .map(|client| {
                                let client_name = text(&client, "name");
                                let menu_name = client_name.clone();
                                let id = text(&client, "id");
                                let public = client["public"] == true;
                                let facts = client.clone();
                                let edit_client = client.clone();
                                let rotate_client = client.clone();
                                let delete_row = client.clone();
                                view! {
                                    <li
                                        class="af-row flex items-start justify-between gap-3"
                                        data-testid="oidc-client-row"
                                    >
                                        <div class="min-w-0">
                                            <p class="flex flex-wrap items-center gap-x-3 gap-y-1">
                                                <span class="af-item-title break-words">{client_name}</span>
                                                <Badge label=Signal::derive(move || {
                                                    tt(context, client_type_key(public))
                                                }) />
                                            </p>
                                            <p class="text-xs text-[var(--af-fg-muted)] break-words">
                                                {move || client_facts(context, &facts)}
                                            </p>
                                        </div>
                                        <ActionMenu label=Signal::derive(move || {
                                            tt_with(
                                                context,
                                                "More actions for {name}",
                                                &[("name", &menu_name)],
                                            )
                                        })>
                                            <button
                                                type="button"
                                                class="af-btn"
                                                disabled=move || blocked.get()
                                                title=move || blocked_reason.get()
                                                on:click=move |_| {
                                                    edit_name.set(text(&edit_client, "name"));
                                                    edit_redirects.set(stored_redirects(&edit_client));
                                                    selected.set(edit_client.clone());
                                                    edit_open.set(true);
                                                }
                                            >
                                                {move || tt(context, "SettingsOidc.edit")}
                                            </button>
                                            <button
                                                type="button"
                                                class="af-btn"
                                                disabled=move || blocked.get() || public
                                                title=move || {
                                                    if public {
                                                        tt(context, "SettingsOidc.errorPublicClient")
                                                    } else {
                                                        blocked_reason.get()
                                                    }
                                                }
                                                on:click=move |_| {
                                                    selected.set(rotate_client.clone());
                                                    rotate.set(true);
                                                }
                                            >
                                                {move || tt(context, "SettingsOidc.rotate")}
                                            </button>
                                            <button
                                                type="button"
                                                class="af-btn"
                                                on:click=move |_| copy_to_clipboard(context, id.clone())
                                            >
                                                {move || tt(context, "SettingsOidc.copyClientId")}
                                            </button>
                                            <button
                                                type="button"
                                                class="af-btn"
                                                data-tone="danger"
                                                disabled=move || blocked.get()
                                                title=move || blocked_reason.get()
                                                on:click=move |_| {
                                                    selected.set(delete_row.clone());
                                                    remove.set(true);
                                                }
                                            >
                                                {move || tt(context, "Delete")}
                                            </button>
                                        </ActionMenu>
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ul>
            </Section>
            <GoogleSignIn provider />
        </div>
        <Modal
            open=add_open
            title=Signal::derive(move || {
                tt(
                    context,
                    match step.get() {
                        0 => "SettingsOidc.addApp",
                        1 => "SettingsOidc.detailsTitle",
                        _ => "SettingsOidc.createdTitle",
                    },
                )
            })
        >
            <Show when=move || step.get() == 0>
                <p class="text-sm text-[var(--af-fg-muted)] mb-3">
                    {move || tt(context, "SettingsOidc.pickPreset")}
                </p>
                <div class="grid sm:grid-cols-2 gap-1 min-w-0">
                    {PRESETS
                        .into_iter()
                        .map(|preset| {
                            view! {
                                <button
                                    type="button"
                                    class="af-option text-left px-3 py-2.5"
                                    data-preset=preset.id
                                    on:click=move |_| {
                                        let base = context.settings.with_untracked(base_domain);
                                        chosen.set(preset.id);
                                        name.set(preset.name.to_string());
                                        redirects
                                            .set(preset_redirects(preset, base.as_deref()).join("\n"));
                                        kind.set("confidential".into());
                                        step.set(1);
                                    }
                                >
                                    <span class="af-item-title block">
                                        {move || {
                                            if preset.name.is_empty() {
                                                tt(context, "SettingsOidc.generic")
                                            } else {
                                                preset.name.to_string()
                                            }
                                        }}
                                    </span>
                                    <span class="block text-xs text-[var(--af-fg-muted)]">
                                        {move || tt(context, "SettingsOidc.needsConfidential")}
                                    </span>
                                    {preset
                                        .pkce_risk
                                        .then(|| {
                                            view! {
                                                <span class="block text-xs text-[var(--af-status-warn)]">
                                                    {move || tt(context, "SettingsOidc.pkceRisk")}
                                                </span>
                                            }
                                        })}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
            <Show when=move || step.get() == 1>
                <form
                    class="space-y-4 min-w-0"
                    novalidate
                    on:submit=move |event| {
                        event.prevent_default();
                        create();
                    }
                >
                    <p
                        data-testid="oidc-preset-hint"
                        class=move || {
                            if find_preset(chosen.get()).pkce_risk {
                                "af-notice af-notice-warn text-sm"
                            } else {
                                "af-notice af-notice-info text-sm"
                            }
                        }
                    >
                        {move || tt(context, find_preset(chosen.get()).hint)}
                    </p>
                    <ClientFields name redirects disabled=blocked />
                    <div class="min-w-0">
                        <p class="text-xs text-[var(--af-fg-muted)] mb-1.5">
                            {move || tt(context, "SettingsOidc.clientType")}
                        </p>
                        <RadioOptions
                            label=Signal::derive(move || tt(context, "SettingsOidc.clientType"))
                            choices=client_type_choices()
                            selected=kind
                            on_select=Callback::new(move |value: String| kind.set(value))
                            disabled=blocked
                        />
                        <p class="text-xs text-[var(--af-fg-muted)] mt-1">
                            {move || tt(context, "SettingsOidc.pkceRequired")}
                        </p>
                    </div>
                    <div class="af-actions af-actions-end">
                        <button type="button" class="af-btn" on:click=move |_| step.set(0)>
                            {move || tt(context, "SettingsOidc.back")}
                        </button>
                        <button
                            type="submit"
                            class="af-btn-primary"
                            disabled=move || {
                                busy.get() || blocked.get()
                                    || !name.with(|name| {
                                        redirects.with(|redirects| registration_is_valid(name, redirects))
                                    })
                            }
                        >
                            {move || tt(context, "SettingsOidc.createApp")}
                        </button>
                    </div>
                </form>
            </Show>
            <Show when=move || add_open.get() && step.get() == 2>
                <ClientCredentials secret provider />
                <div class="af-actions af-actions-end mt-4">
                    <button type="button" class="af-btn" on:click=move |_| add_open.set(false)>
                        {move || tt(context, "SettingsOidc.done")}
                    </button>
                </div>
            </Show>
        </Modal>
        <Modal open=edit_open title=Signal::derive(move || tt(context, "SettingsOidc.editTitle"))>
            <form
                class="space-y-4 min-w-0"
                novalidate
                on:submit=move |event| {
                    event.prevent_default();
                    save();
                }
            >
                <ClientFields name=edit_name redirects=edit_redirects disabled=blocked />
                <p class="text-xs text-[var(--af-fg-muted)]">
                    {move || tt(context, "SettingsOidc.typeFixed")}
                </p>
                <div class="af-actions af-actions-end">
                    <button type="button" class="af-btn" on:click=move |_| edit_open.set(false)>
                        {move || tt(context, "Cancel")}
                    </button>
                    <button
                        type="submit"
                        class="af-btn-primary"
                        disabled=move || {
                            let unchanged = selected
                                .with(|client| {
                                    edit_name.with(|name| name.trim() == text(client, "name"))
                                        && edit_redirects
                                            .with(|text| {
                                                redirect_lines(text)
                                                    == redirect_lines(&stored_redirects(client))
                                            })
                                });
                            busy.get() || blocked.get() || unchanged
                                || !edit_name.with(|name| {
                                    edit_redirects
                                        .with(|redirects| registration_is_valid(name, redirects))
                                })
                        }
                    >
                        {move || tt(context, "Common.saveChanges")}
                    </button>
                </div>
            </form>
        </Modal>
        <Modal open=reveal title=Signal::derive(move || tt(context, "SettingsOidc.rotatedTitle"))>
            // Mounted only while open, so the secret exists in one place.
            <Show when=move || reveal.get()>
                <ClientCredentials secret provider />
            </Show>
            <div class="af-actions af-actions-end mt-4">
                <button type="button" class="af-btn" on:click=move |_| reveal.set(false)>
                    {move || tt(context, "SettingsOidc.done")}
                </button>
            </div>
        </Modal>
        <ConfirmDialog
            open=rotate
            title="SettingsOidc.rotateTitle"
            message=move || {
                let name = selected_name.get();
                tt_with(context, "SettingsOidc.rotateMessage", &[("name", &name)])
            }
            confirm_label="SettingsOidc.rotate"
            busy
            on_confirm=rotate_secret
        />
        <ConfirmDialog
            open=remove
            title="Delete OIDC client?"
            danger=true
            message=move || {
                let name = selected_name.get();
                tt_with(context, "SettingsOidc.deleteMessage", &[("name", &name)])
            }
            confirm_label="Delete"
            busy
            on_confirm=delete_client
        />
    }
}

#[cfg(test)]
mod tests;
