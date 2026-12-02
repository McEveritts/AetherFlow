//! Outline VPN: hand an administrator the Outline Manager connection config.
//!
//! The config grants full control of the Outline server, so it is fetched only
//! on an explicit click (the API audits each reveal), never for remote/peer
//! servers, and forgotten whenever the session, server, or admin role changes.
use super::helpers::copy_text;
use crate::state::app;
use crate::tabs::l10n::tt;
use af_web_core::api::ApiClient;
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
            <div class="space-y-3">
                <p class="text-sm text-slate-400">
                    {move || tt(
                        context,
                        "Copy the connection config, then open the Outline Manager desktop app, choose Set up Outline anywhere, and paste it. It grants full control of this VPN server, so keep it private.",
                    )}
                </p>
                <Show when=move || shown.get() && config.with(Option::is_some)>
                    <div class="space-y-1.5">
                        <label
                            for="outline-manager-config"
                            class="block text-xs font-medium text-slate-400"
                        >
                            {move || tt(context, "Outline Manager config")}
                        </label>
                        <textarea
                            id="outline-manager-config"
                            node_ref=textarea
                            readonly
                            rows="3"
                            spellcheck="false"
                            autocomplete="off"
                            class="af-input w-full font-mono text-xs break-all"
                            prop:value=move || config.get().unwrap_or_default()
                            on:focus=move |_| {
                                if let Some(element) = textarea.get_untracked() {
                                    element.select();
                                }
                            }
                        ></textarea>
                    </div>
                </Show>
                <div class="flex flex-wrap justify-between items-center gap-3 pt-1">
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-btn"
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
                                    tt(context, "Hide config")
                                } else {
                                    tt(context, "Show config")
                                }
                            }}
                        </button>
                        <a
                            class="af-btn"
                            href=OUTLINE_MANAGER_DOWNLOAD_URL
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            {move || tt(context, "Get Outline Manager")}
                        </a>
                    </div>
                    <button
                        type="button"
                        data-af-autofocus="true"
                        class="af-btn-primary"
                        disabled=move || loading.get()
                        on:click=move |_| request(true)
                    >
                        {move || {
                            if loading.get() {
                                tt(context, "Reading config…")
                            } else {
                                tt(context, "Copy Manager config")
                            }
                        }}
                    </button>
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
