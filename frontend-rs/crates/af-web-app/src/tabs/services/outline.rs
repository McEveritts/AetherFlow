//! Outline VPN: hand an administrator the Outline Manager connection config.
//!
//! The config grants full control of the Outline server, so it is fetched only
//! on an explicit click (the API audits each reveal), never for remote/peer
//! servers, and forgotten whenever the session, server, or admin role changes.
use super::helpers::copy_text;
use crate::state::app;
use crate::tabs::l10n::tt;
use af_web_core::api::ApiClient;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

const OUTLINE_MANAGER_CONFIG_PATH: &str = "/api/v1/admin/services/outlinevpn/manager-config";
const OUTLINE_MANAGER_DOWNLOAD_URL: &str = "https://getoutline.org/get-started/";

pub(super) fn is_outline_service(service: &Value) -> bool {
    ["id", "slug"]
        .into_iter()
        .any(|key| service[key] == "outlinevpn")
}

/// Body of the Services card's "Outline Manager access" dialog (also reused on Network → Outline).
#[component]
pub(crate) fn OutlineManagerAccess() -> impl IntoView {
    let context = app();
    let config = RwSignal::new(None::<String>);
    let shown = RwSignal::new(false);
    let loading = RwSignal::new(false);
    let ticket = RwSignal::new(0u64);
    let textarea = NodeRef::<leptos::html::Textarea>::new();
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.active_server_id.track();
        let _ = context.is_admin();
        ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        config.set(None);
        shown.set(false);
        loading.set(false);
    });
    let select_config = move || {
        // Wait a frame so a just-revealed textarea exists before selecting it.
        request_animation_frame(move || {
            if let Some(element) = textarea.get_untracked() {
                let _ = element.focus();
                element.select();
            }
        });
    };
    let copy = move |value: String| {
        spawn_local(async move {
            match copy_text(&value).await {
                Ok(()) => context.toast(tt(context, "Outline Manager config copied"), false),
                Err(_) => {
                    if shown.is_disposed() {
                        return;
                    }
                    // Insecure origins and some browsers block async clipboard
                    // writes; leave the text selected for a manual copy.
                    shown.set(true);
                    select_config();
                    context.toast(
                        tt(
                            context,
                            "Clipboard unavailable. The config is selected below; copy it manually.",
                        ),
                        true,
                    );
                }
            }
        });
    };
    let request = move |copy_after: bool| {
        if !context.is_admin_untracked() || context.is_remote_untracked() || loading.get_untracked()
        {
            return;
        }
        if let Some(value) = config.get_untracked() {
            if copy_after {
                copy(value);
            } else {
                shown.set(true);
            }
            return;
        }
        ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let issued = ticket.get_untracked();
        loading.set(true);
        spawn_local(async move {
            let result = ApiClient.post(OUTLINE_MANAGER_CONFIG_PATH, None).await;
            if ticket.try_get_untracked() != Some(issued) {
                return;
            }
            loading.set(false);
            match result {
                Ok(payload) => match payload["manager_config"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                {
                    Some(value) => {
                        config.set(Some(value.to_string()));
                        if copy_after {
                            copy(value.to_string());
                        } else {
                            shown.set(true);
                        }
                    }
                    None => context.toast(tt(context, "Outline Manager config unavailable"), true),
                },
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    view! {
        <Show when=move || context.is_admin() && !context.is_remote()>
            <div data-ui="v2" class="af-svc-outline">
                <p class="af-svc-dlg-copy">
                    {move || tt(
                        context,
                        "Copy the connection config, then open the Outline Manager desktop app, choose Set up Outline anywhere, and paste it. It grants full control of this VPN server, so keep it private.",
                    )}
                </p>
                <Show when=move || shown.get() && config.with(Option::is_some)>
                    <div class="af-v2-field">
                        <label for="outline-manager-config">
                            {move || tt(context, "Outline Manager config")}
                        </label>
                        <textarea
                            id="outline-manager-config"
                            node_ref=textarea
                            readonly
                            rows="2"
                            spellcheck="false"
                            autocomplete="off"
                            class="af-v2-input af-v2-input--mono af-svc-outline-config"
                            prop:value=move || config.get().unwrap_or_default()
                            on:focus=move |_| {
                                if let Some(element) = textarea.get_untracked() {
                                    element.select();
                                }
                            }
                        ></textarea>
                    </div>
                </Show>
                <div class="af-svc-dlg-foot af-svc-outline-foot">
                    <button
                        type="button"
                        class="af-v2-btn af-svc-outline-toggle"
                        data-variant="ghost"
                        disabled=move || loading.get()
                        aria-pressed=move || shown.get().to_string()
                        on:click=move |_| {
                            if shown.get_untracked() {
                                shown.set(false);
                            } else {
                                request(false);
                            }
                        }
                    >
                        {move || {
                            if shown.get() {
                                view! {
                                    <Icon name=IconName::EyeOff />
                                    <span>{tt(context, "Hide config")}</span>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <Icon name=IconName::Eye />
                                    <span>{tt(context, "Show config")}</span>
                                }
                                .into_any()
                            }
                        }}
                    </button>
                    <div class="af-svc-outline-actions">
                        <a
                            class="af-v2-btn"
                            href=OUTLINE_MANAGER_DOWNLOAD_URL
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            <Icon name=IconName::ExternalLink />
                            <span>{move || tt(context, "Get Outline Manager")}</span>
                        </a>
                        <button
                            type="button"
                            data-af-autofocus="true"
                            class="af-v2-btn-primary"
                            disabled=move || loading.get()
                            on:click=move |_| request(true)
                        >
                            <Icon name=IconName::Copy />
                            <span>
                                {move || {
                                    if loading.get() {
                                        tt(context, "Reading config…")
                                    } else {
                                        tt(context, "Copy Manager config")
                                    }
                                }}
                            </span>
                        </button>
                    </div>
                </div>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::is_outline_service;
    use serde_json::json;

    #[test]
    fn only_the_outline_vpn_card_offers_manager_access() {
        assert!(is_outline_service(&json!({ "id": "outlinevpn" })));
        assert!(is_outline_service(
            &json!({ "slug": "outlinevpn", "id": "af-outlinevpn" })
        ));
        for other in ["wireguard", "outline", "af-outlinevpn", ""] {
            assert!(!is_outline_service(&json!({ "id": other })), "{other}");
        }
    }
}
