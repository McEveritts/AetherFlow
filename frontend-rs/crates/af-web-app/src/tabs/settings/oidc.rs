use super::*;
use af_web_ui::{ActionMenu, Icon, IconName};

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

fn client_type_chip(
    context: crate::state::AppContext,
    public: bool,
) -> (String, Option<&'static str>) {
    if public {
        (
            format!("{} · PKCE", tt(context, "SettingsOidc.public")),
            Some("accent"),
        )
    } else {
        (tt(context, "SettingsOidc.confidential"), None)
    }
}

/// First visible letter for a connected app or preset mark.
fn client_initial(name: &str) -> String {
    name.chars()
        .find(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "A".to_string())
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
        <label class="af-v2-field min-w-0">
            <span class="af-v2-field-label">
                {move || tt(context, "SettingsOidc.appName")}
            </span>
            <input
                class="af-input af-v2-input w-full min-w-0"
                type="text"
                autocomplete="off"
                required
                disabled=move || disabled.get()
                prop:value=move || name.get()
                on:input=move |event| name.set(event_target_value(&event))
            />
        </label>
        <div class="af-v2-field min-w-0">
            <label class="af-v2-field min-w-0">
                <span class="af-v2-field-label">
                    {move || tt(context, "SettingsOidc.redirectUris")}
                </span>
                <textarea
                    class="af-input af-v2-input w-full min-w-0 font-mono"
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
            <p class="af-v2-hint" id=hint_id>
                {move || tt(context, "SettingsOidc.redirectHint")}
            </p>
            <ul
                class="af-set-field-errors"
                id=error_id
                aria-live="polite"
                data-testid="oidc-redirect-errors"
            >
                {move || {
                    problems
                        .get()
                        .into_iter()
                        .map(|(line, problem)| {
                            let reason = tt(context, problem.key());
                            view! {
                                <li class="af-v2-hint af-set-field-error" data-tone="bad">
                                    <Icon name=IconName::CircleAlert class="af-set-error-icon" />
                                    <span>
                                        {tt_with(
                                            context,
                                            "SettingsOidc.uriLine",
                                            &[("line", &line.to_string()), ("reason", &reason)],
                                        )}
                                    </span>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </div>
    }
}

/// The credentials of a new or rotated app and the dialog's single action row.
/// The secret is not stored anywhere else, so this is the only time it can be read.
#[component]
fn ClientCredentials(
    secret: RwSignal<Value>,
    provider: ApiResource,
    on_done: Callback<()>,
) -> impl IntoView {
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
        <div class="af-set-creds min-w-0" data-testid="oidc-credentials">
            {move || {
                let (tone, notice, key) = if has_secret.get() {
                    ("warn", "af-notice af-notice-warn", "SettingsOidc.secretOnce")
                } else {
                    ("accent", "af-notice af-notice-info", "SettingsOidc.publicNoSecret")
                };
                view! {
                    <SettingsCallout tone=tone role="" class=notice>
                        {move || tt(context, key)}
                    </SettingsCallout>
                }
            }}
            <CopyField label="Client ID" value=client_id testid="oidc-client-id" />
            <Show when=move || has_secret.get()>
                <CopyField label="Client secret" value=client_secret testid="oidc-client-secret" />
            </Show>
            <CopyField label="SettingsOidc.issuer" value=issuer />
            <div class="af-v2-field min-w-0">
                <p class="af-v2-field-label">
                    {move || tt(context, "SettingsOidc.configBlock")}
                </p>
                <pre
                    class="af-code af-v2-code af-set-config-pre af-set-wrap"
                    data-testid="oidc-config-block"
                >
                    {move || block.with(|block| wrapped_value(block))}
                </pre>
            </div>
            <div class="af-actions af-actions-end af-set-modal-foot">
                <button
                    type="button"
                    class="af-btn"
                    data-variant="ghost"
                    on:click=move |_| copy_to_clipboard(context, block.get_untracked())
                >
                    <Icon name=IconName::Copy class="af-set-btn-icon" />
                    <span>{move || tt(context, "SettingsOidc.copyConfig")}</span>
                </button>
                <button
                    type="button"
                    class="af-btn"
                    data-variant="ghost"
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
                    <Icon name=IconName::Download class="af-set-btn-icon" />
                    <span>{move || tt(context, "Download credentials")}</span>
                </button>
                <button type="button" class="af-btn-primary" on:click=move |_| on_done.run(())>
                    {move || tt(context, "SettingsOidc.done")}
                </button>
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
        <SettingsGroup title="SettingsOidc.providerTitle" panel=false>
                <ResourceFeedback resource=provider />
                <div class="af-v2-panel af-set-list af-set-idp-list af-set-copyrows">
                    <Show
                        when=move || addressed.get()
                        fallback=move || {
                            view! {
                                    <div class="af-set-idp-fallback">
                                    <SettingsCallout
                                        tone="warn"
                                        testid="oidc-issuer-unavailable"
                                        class="af-notice af-notice-warn"
                                    >
                                        {move || tt(context, "SettingsOidc.issuerUnavailable")}
                                    </SettingsCallout>
                                </div>
                            }
                        }
                    >
                        <div class="af-set-row af-set-idp-row">
                            <CopyField
                                icon_only=true
                                label="SettingsOidc.issuer"
                                value=field("issuer")
                                testid="oidc-issuer"
                            />
                        </div>
                        <div class="af-set-row af-set-idp-row">
                            <CopyField
                                icon_only=true
                                label="SettingsOidc.discoveryUrl"
                                value=field("discoveryUrl")
                                testid="oidc-discovery-url"
                            />
                        </div>
                    </Show>
                    <details
                        class="af-v2-disclosure af-set-endpoints"
                        data-testid="oidc-endpoints"
                    >
                        <summary class="af-disclosure af-set-endpoints-summary">
                            <Icon
                                name=IconName::ChevronDown
                                class="af-v2-disclosure-chevron"
                            />
                            <span class="af-set-endpoints-title">
                                {move || tt(context, "SettingsOidc.endpoints")}
                            </span>
                        </summary>
                        <div class="af-set-endpoints-body">
                            <Show when=move || addressed.get()>
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.authorizationEndpoint"
                                    value=field("authorizationEndpoint")
                                />
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.tokenEndpoint"
                                    value=field("tokenEndpoint")
                                />
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.userinfoEndpoint"
                                    value=field("userinfoEndpoint")
                                />
                                <CopyField icon_only=true label="SettingsOidc.jwksUri" value=field("jwksUri") />
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.revocationEndpoint"
                                    value=field("revocationEndpoint")
                                />
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.introspectionEndpoint"
                                    value=field("introspectionEndpoint")
                                />
                                <CopyField
                                    icon_only=true
                                    label="SettingsOidc.deviceEndpoint"
                                    value=field("deviceAuthorizationEndpoint")
                                />
                            </Show>
                            <CopyField icon_only=true label="SettingsOidc.scopes" value=list("scopes", " ") />
                            <CopyField
                                icon_only=true
                                label="SettingsOidc.grantTypes"
                                value=list("grantTypes", ", ")
                            />
                            <CopyField icon_only=true label="SettingsOidc.pkce" value=list("pkce", ", ") />
                            <CopyField icon_only=true label="SettingsOidc.signingAlg" value=field("signingAlg") />
                        </div>
                    </details>
                </div>
        </SettingsGroup>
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
        <div data-testid="oidc-google">
            <SettingsGroup
                title="SettingsOidc.googleTitle"
                description="SettingsOidc.googleIntro"
                panel=false
            >
                <div class="af-v2-panel af-set-list af-set-copyrows">
                    <div class="af-set-row af-set-row--switch">
                        <div class="af-set-row-text">
                            <div class="af-set-row-title af-set-env-vars af-set-mono af-set-wrap">
                                {wrapped_value(
                                    "GOOGLE_CLIENT_ID · GOOGLE_CLIENT_SECRET · GOOGLE_REDIRECT_URI",
                                )}
                            </div>
                        </div>
                        <div class="af-set-row-control">
                            {move || {
                                known.get().map(|configured| {
                                    view! {
                                        <span
                                            class="af-v2-chip af-v2-chip--sm"
                                            data-tone=configured.then_some("ok")
                                        >
                                            {configured
                                                .then(|| view! { <span class="af-v2-dot"></span> })}
                                            <span>
                                                {move || {
                                                    tt(
                                                        context,
                                                        if configured {
                                                            "SettingsOidc.googleConfigured"
                                                        } else {
                                                            "SettingsOidc.googleNotConfigured"
                                                        },
                                                    )
                                                }}
                                            </span>
                                        </span>
                                    }
                                })
                            }}
                        </div>
                    </div>
                    <Show when=move || !redirect.with(String::is_empty)>
                        <div class="af-set-row af-set-idp-row">
                            <CopyField icon_only=true label="SettingsOidc.googleRedirect" value=redirect />
                        </div>
                    </Show>
                </div>
            </SettingsGroup>
        </div>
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
        // Without the settings grant nothing here is known, so nothing is claimed:
        // the pane keeps its head and the one permission callout.
        <Show when=move || can_read_settings.get()>
        <div class="af-set-stack min-w-0">
            <Show when=move || context.is_remote()>
                <SettingsCallout
                    testid="oidc-remote-readonly-note"
                    class="af-notice af-notice-info"
                >
                    {move || tt(context, "PeerSwitch.oidcRemoteReadOnly")}
                </SettingsCallout>
            </Show>
            <IdentityProvider provider />
            <SettingsGroup
                title="SettingsOidc.appsTitle"
                panel=false
                tools=move || {
                    view! {
                        <button
                            type="button"
                            class="af-btn af-v2-btn--sm"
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
                            <Icon name=IconName::Plus class="af-set-btn-icon" />
                            <span>{move || tt(context, "SettingsOidc.addApp")}</span>
                        </button>
                    }
                }
            >
                    <ResourceFeedback resource=clients />
                    <Show when=move || {
                        clients.data.with(|value| value["clients"].is_array())
                            && rows.with(Vec::is_empty)
                    }>
                        <div class="af-v2-panel af-set-empty-panel">
                            <SettingsEmpty
                                title="SettingsOidc.emptyTitle"
                                description="SettingsOidc.emptyDescription"
                            />
                        </div>
                    </Show>
                    <Show when=move || !rows.with(Vec::is_empty)>
                        <div class="af-v2-panel af-set-list">
                            <ul
                                class="af-set-app-list min-w-0"
                                aria-label=move || tt(context, "SettingsOidc.appsTitle")
                            >
                                {move || {
                                    rows.get()
                                        .into_iter()
                                        .map(|client| {
                                            let client_name = text(&client, "name");
                                            let mark = client_initial(&client_name);
                                            let menu_name = client_name.clone();
                                            let id = text(&client, "id");
                                            let public = client["public"] == true;
                                            let facts = client.clone();
                                            let edit_client = client.clone();
                                            let rotate_client = client.clone();
                                            let delete_row = client.clone();
                                            view! {
                                                <li
                                                    class="af-row af-set-item"
                                                    data-testid="oidc-client-row"
                                                >
                                                    <span class="af-set-item-mark" aria-hidden="true">
                                                        {mark}
                                                    </span>
                                                    <div class="af-set-item-body">
                                                        <div class="af-set-item-name">
                                                            <span class="af-item-title break-words">
                                                                {client_name}
                                                            </span>
                                                            {move || {
                                                                let (label, tone) = client_type_chip(context, public);
                                                                view! {
                                                                    <span
                                                                        class="af-v2-chip af-v2-chip--sm"
                                                                        data-tone=tone
                                                                    >
                                                                        {label}
                                                                    </span>
                                                                }
                                                            }}
                                                        </div>
                                                        <p class="af-set-item-sub break-words">
                                                            {move || client_facts(context, &facts)}
                                                        </p>
                                                    </div>
                                                    <div class="af-set-item-actions">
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
                                                                    edit_redirects
                                                                        .set(stored_redirects(&edit_client));
                                                                    selected.set(edit_client.clone());
                                                                    edit_open.set(true);
                                                                }
                                                            >
                                                                <Icon
                                                                    name=IconName::SquarePen
                                                                    class="af-set-btn-icon"
                                                                />
                                                                <span>{move || tt(context, "SettingsOidc.edit")}</span>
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
                                                                <Icon
                                                                    name=IconName::RefreshCw
                                                                    class="af-set-btn-icon"
                                                                />
                                                                <span>
                                                                    {move || tt(context, "SettingsOidc.rotate")}
                                                                </span>
                                                            </button>
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                on:click=move |_| {
                                                                    copy_to_clipboard(context, id.clone())
                                                                }
                                                            >
                                                                <Icon
                                                                    name=IconName::Copy
                                                                    class="af-set-btn-icon"
                                                                />
                                                                <span>
                                                                    {move || tt(context, "SettingsOidc.copyClientId")}
                                                                </span>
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
                                                                <Icon
                                                                    name=IconName::Trash
                                                                    class="af-set-btn-icon"
                                                                />
                                                                <span>{move || tt(context, "Delete")}</span>
                                                            </button>
                                                        </ActionMenu>
                                                    </div>
                                                </li>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </ul>
                        </div>
                    </Show>
            </SettingsGroup>
            <GoogleSignIn provider />
        </div>
        </Show>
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
                <p class="af-set-dialog-lead">
                    {move || tt(context, "SettingsOidc.pickPreset")}
                </p>
                <div class="af-set-preset-grid min-w-0">
                    {PRESETS
                        .into_iter()
                        .map(|preset| {
                            let mark = if preset.name.is_empty() {
                                "G".to_string()
                            } else {
                                client_initial(preset.name)
                            };
                            view! {
                                <button
                                    type="button"
                                    class="af-option af-v2-card af-set-preset-card"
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
                                    <span
                                        class="af-set-item-mark af-set-preset-mark"
                                        aria-hidden="true"
                                    >
                                        {mark}
                                    </span>
                                    <span class="af-set-preset-body">
                                        <span class="af-item-title af-set-preset-title">
                                            {move || {
                                                if preset.name.is_empty() {
                                                    tt(context, "SettingsOidc.generic")
                                                } else {
                                                    preset.name.to_string()
                                                }
                                            }}
                                        </span>
                                        <span class="af-set-preset-desc">
                                            {move || tt(context, "SettingsOidc.needsConfidential")}
                                        </span>
                                        {preset
                                            .pkce_risk
                                            .then(|| {
                                                view! {
                                                    <span
                                                        class="af-v2-chip af-v2-chip--sm af-set-preset-warn"
                                                        data-tone="warn"
                                                    >
                                                        {move || tt(context, "SettingsOidc.pkceRisk")}
                                                    </span>
                                                }
                                            })}
                                    </span>
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </Show>
            <Show when=move || step.get() == 1>
                <form
                    class="af-set-modal-form min-w-0"
                    novalidate
                    on:submit=move |event| {
                        event.prevent_default();
                        create();
                    }
                >
                    {move || {
                        let (tone, notice) = if find_preset(chosen.get()).pkce_risk {
                            ("warn", "af-notice af-notice-warn")
                        } else {
                            ("accent", "af-notice af-notice-info")
                        };
                        view! {
                            <SettingsCallout
                                tone=tone
                                role=""
                                testid="oidc-preset-hint"
                                class=notice
                            >
                                {move || tt(context, find_preset(chosen.get()).hint)}
                            </SettingsCallout>
                        }
                    }}
                    <ClientFields name redirects disabled=blocked />
                    <div class="af-v2-field min-w-0">
                        <p class="af-v2-field-label">
                            {move || tt(context, "SettingsOidc.clientType")}
                        </p>
                        <div class="af-set-modal-choices">
                            <RadioOptions
                                label=Signal::derive(move || tt(context, "SettingsOidc.clientType"))
                                choices=client_type_choices()
                                selected=kind
                                on_select=Callback::new(move |value: String| kind.set(value))
                                disabled=blocked
                            />
                        </div>
                        <p class="af-v2-hint">
                            {move || tt(context, "SettingsOidc.pkceRequired")}
                        </p>
                    </div>
                    <div class="af-actions af-actions-end af-set-modal-foot">
                        <button
                            type="button"
                            class="af-btn"
                            data-variant="ghost"
                            on:click=move |_| step.set(0)
                        >
                            {move || tt(context, "SettingsOidc.back")}
                        </button>
                        <button
                            type="submit"
                            class="af-btn-primary"
                            disabled=move || {
                                busy.get()
                                    || blocked.get()
                                    || !name.with(|name| {
                                        redirects
                                            .with(|redirects| registration_is_valid(name, redirects))
                                    })
                            }
                        >
                            {move || tt(context, "SettingsOidc.createApp")}
                        </button>
                    </div>
                </form>
            </Show>
            <Show when=move || add_open.get() && step.get() == 2>
                <ClientCredentials
                    secret
                    provider
                    on_done=Callback::new(move |()| add_open.set(false))
                />
            </Show>
        </Modal>
        <Modal open=edit_open title=Signal::derive(move || tt(context, "SettingsOidc.editTitle"))>
            <form
                class="af-set-modal-form min-w-0"
                novalidate
                on:submit=move |event| {
                    event.prevent_default();
                    save();
                }
            >
                <ClientFields name=edit_name redirects=edit_redirects disabled=blocked />
                <p class="af-set-note">
                    <Icon name=IconName::Info class="af-set-note-icon" />
                    <span>{move || tt(context, "SettingsOidc.typeFixed")}</span>
                </p>
                <div class="af-actions af-actions-end af-set-modal-foot">
                    <button
                        type="button"
                        class="af-btn"
                        data-variant="ghost"
                        on:click=move |_| edit_open.set(false)
                    >
                        {move || tt(context, "Cancel")}
                    </button>
                    <button
                        type="submit"
                        class="af-btn-primary"
                        disabled=move || {
                            let unchanged = selected.with(|client| {
                                edit_name.with(|name| name.trim() == text(client, "name"))
                                    && edit_redirects.with(|text| {
                                        redirect_lines(text)
                                            == redirect_lines(&stored_redirects(client))
                                    })
                            });
                            busy.get()
                                || blocked.get()
                                || unchanged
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
                <ClientCredentials
                    secret
                    provider
                    on_done=Callback::new(move |()| reveal.set(false))
                />
            </Show>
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
