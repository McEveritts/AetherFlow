//! Provider connection credentials and server identity checks.
use super::common::*;
use super::types::*;
use af_models::api_streaming::{
    TestStreamingServerRequest, TestStreamingServerResponse, UpdateStreamingServerRequest,
    UpdateStreamingServerResponse,
};
use af_web_core::api::{json_body, ApiClient};
use af_web_core::draft::FormDraft;
use af_web_shared::busy::BusyGuard;
use af_web_shared::l10n::{fmt_label, tt, Modal};
use af_web_shared::state::{app, PeerArea};
use af_web_shared::typed_feedback::is_decode_error;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;
pub(super) fn supported_streaming_provider(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "jellyfin" => Some("jellyfin"),
        "emby" => Some("emby"),
        "plex" => Some("plex"),
        _ => None,
    }
}

pub(super) fn streaming_server_save_path(
    provider: &str,
    test: bool,
) -> Result<(String, &'static str), String> {
    let canonical = supported_streaming_provider(provider).ok_or_else(|| {
        "Unsupported streaming provider; expected jellyfin, emby, or plex.".to_string()
    })?;
    let path = if test {
        "/api/v1/admin/streaming/servers/test".to_string()
    } else {
        format!("/api/v1/admin/streaming/servers/{canonical}")
    };
    Ok((path, canonical))
}

#[component]
pub(super) fn StreamingServerSettings(
    open: RwSignal<bool>,
    server: RwSignal<ProviderStatus>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(json!({})));
    let busy = RwSignal::new(false);
    let generation = RwSignal::new(0u64);
    let result = RwSignal::new(None::<(String, bool)>);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        let editable = context.is_admin() && context.can_write_area(PeerArea::Settings);
        let is_open = open.get();
        let server = server.get();
        generation.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        result.set(None);
        if is_open && !editable {
            open.set(false);
        }
        draft.set(FormDraft::new(if is_open && editable {
            json!({"name":server.name,"url":server.url,"apiKey":"","enabled":server.enabled})
        } else {
            json!({})
        }));
    });
    let save = Callback::new(move |test: bool| {
        if busy.get_untracked()
            || !open.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        let provider = server.with_untracked(|s| s.provider.clone());
        let Ok(form) = draft.with_untracked(FormDraft::value) else {
            return;
        };
        if text(&form, "url").trim().is_empty() {
            result.set(Some(("A server URL is required.".into(), true)));
            return;
        }
        let (path, canonical_provider) = match streaming_server_save_path(&provider, test) {
            Ok(target) => target,
            Err(message) => {
                result.set(Some((message, true)));
                return;
            }
        };
        let body = if test {
            json_body(&TestStreamingServerRequest {
                provider: canonical_provider.to_string(),
                url: text(&form, "url"),
                api_key: text(&form, "apiKey").into(),
            })
        } else {
            json_body(&UpdateStreamingServerRequest {
                name: text(&form, "name"),
                url: text(&form, "url"),
                api_key: text(&form, "apiKey").into(),
                enabled: form["enabled"] == true,
            })
        };
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let grant_epoch = context.area_revocation_epoch_untracked(PeerArea::Settings);
        generation.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = generation.get_untracked();
        busy.set(true);
        let guard = BusyGuard::for_generation(busy, generation, ticket);
        spawn_local(async move {
            let _guard = guard;
            let is_current = || {
                generation.try_get_untracked() == Some(ticket)
                    && open.try_get_untracked() == Some(true)
                    && context.session_epoch.try_get_untracked() == Some(session_epoch)
                    && context.server_epoch.try_get_untracked() == Some(server_epoch)
                    && context.area_revocation_epoch_untracked(PeerArea::Settings) == grant_epoch
                    && context.is_admin_untracked()
                    && context.can_write_area_untracked(PeerArea::Settings)
            };
            if !is_current() {
                return;
            }
            let response = if test {
                ApiClient
                    .post_typed::<TestStreamingServerResponse>(&path, Some(&body))
                    .await
                    .map(|data| (!data.ok, data.message, Some(data.server)))
            } else {
                ApiClient
                    .put_typed::<UpdateStreamingServerResponse>(&path, Some(&body))
                    .await
                    .map(|data| (false, data.message, data.server))
            };
            if !is_current() {
                return;
            }
            match response {
                Ok((rejected, message, checked)) => {
                    let failed = rejected
                        || checked.is_some_and(|server| {
                            matches!(server.status.as_str(), "unreachable" | "unavailable")
                        });
                    let message = if !message.is_empty() {
                        message
                    } else if test {
                        "Server identity check completed.".to_string()
                    } else {
                        "Server configuration saved.".to_string()
                    };
                    if !test || !failed {
                        on_changed.run(());
                    }
                    if server.with_untracked(|s| s.provider.clone()) == provider {
                        result.set(Some((message.clone(), failed)));
                        if !test && !failed {
                            open.set(false);
                        }
                    }
                    context.toast(tt(context, &message), failed);
                }
                Err(e) => {
                    // The connection is saved even when the answer cannot be read.
                    if !test && is_decode_error(&e) {
                        on_changed.run(());
                    }
                    result.set(Some((e.message, true)));
                }
            }
        });
    });
    view! {
        <Modal open title="Streaming server connection & identity">
            <div class="af-st-form">
                {move || {
                    // Provider, identity and state: only what the server reported.
                    let line = server.with(|s| {
                        let status = if s.status.trim().is_empty() {
                            String::new()
                        } else {
                            tt(context, provider_status_key(&s.status))
                        };
                        join_known(
                            &tt(context, "Provider {provider} · server identity {id} · {status}"),
                            &[
                                ("provider", &fmt_label(&s.provider)),
                                ("id", &s.server_id),
                                ("status", &status),
                            ],
                        )
                    });
                    (!line.is_empty())
                        .then(|| view! { <p class="af-v2-meta af-st-conn-meta break-words">{line}</p> })
                }}
                {["name", "url", "apiKey"]
                    .into_iter()
                    .map(|field| {
                        view! {
                            <label class="af-v2-field">
                                <span>{move || connection_field_label(context, field)}</span>
                                <input
                                    class="af-v2-input"
                                    disabled=move || busy.get()
                                    type=if field == "apiKey" { "password" } else { "text" }
                                    autocomplete="off"
                                    prop:value=move || {
                                        draft.with(|d| {
                                            d.value().map(|v| text(&v, field)).unwrap_or_default()
                                        })
                                    }
                                    on:input=move |e| {
                                        draft.update(|d| {
                                            let _ = d.edit(field, json!(event_target_value(&e)));
                                        })
                                    }
                                />
                            </label>
                        }
                    })
                    .collect_view()}
                <p class="af-v2-hint">
                    {move || tt(
                        context,
                        "Leave the API key blank to preserve the stored credential. Identity is obtained from the upstream server, never guessed from its name.",
                    )}
                </p>
                <label class="af-st-switch-row">
                    <span class="af-st-switch-title">
                        {move || tt(context, "Enable live tracking")}
                    </span>
                    <input
                        type="checkbox"
                        role="switch"
                        class="af-v2-switch"
                        disabled=move || busy.get()
                        prop:checked=move || {
                            draft.with(|d| d.value().is_ok_and(|v| v["enabled"] == true))
                        }
                        on:change=move |e| {
                            draft.update(|d| {
                                let _ = d.edit("enabled", json!(event_target_checked(&e)));
                            })
                        }
                    />
                </label>
                {move || {
                    result.get().map(|(message, failed)| {
                        let (tone, icon) = connection_result_presentation(failed);
                        view! {
                            <div role="status" class="af-v2-callout" data-tone=tone>
                                <div class="af-v2-callout-title">
                                    <Icon name=icon />
                                    <span>{move || tt(context, &message)}</span>
                                </div>
                            </div>
                        }
                    })
                }}
                <div class="af-st-form-foot">
                    <button
                        type="button"
                        class="af-v2-btn"
                        data-variant="ghost"
                        disabled=move || busy.get()
                        on:click=move |_| open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn"
                        disabled=move || {
                            busy.get() || !context.can_write_area(af_web_shared::state::PeerArea::Settings)
                        }
                        title=move || {
                            context
                                .area_block_reason(af_web_shared::state::PeerArea::Settings, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| save.run(true)
                    >
                        <Icon name=IconName::ShieldCheck />
                        {move || tt(context, "Test and verify identity")}
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn-primary"
                        disabled=move || {
                            busy.get() || !context.can_write_area(af_web_shared::state::PeerArea::Settings)
                        }
                        title=move || {
                            context
                                .area_block_reason(af_web_shared::state::PeerArea::Settings, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| save.run(false)
                    >
                        {move || tt(context, "Save connection")}
                    </button>
                </div>
            </div>
        </Modal>
    }
}

fn connection_result_presentation(failed: bool) -> (&'static str, IconName) {
    if failed {
        ("bad", IconName::CircleAlert)
    } else {
        ("ok", IconName::ShieldCheck)
    }
}

/// The label of a connection field. The catalog's English entries for these
/// wire names are the names themselves, so the shared wording is used where it
/// exists and the name is otherwise shown as words (`url` reads `URL`).
fn connection_field_label(context: af_web_shared::state::AppContext, field: &str) -> String {
    match field {
        "name" => tt(context, "Name"),
        "apiKey" => tt(context, "API key"),
        other => {
            let translated = tt(context, other);
            if translated == other {
                fmt_label(other)
            } else {
                translated
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_save_and_test_accept_jellyfin_emby_and_plex() {
        for provider in ["jellyfin", "emby", "plex", " Plex "] {
            let canonical = supported_streaming_provider(provider).expect("supported provider");
            assert_eq!(
                streaming_server_save_path(provider, false).unwrap(),
                (
                    format!("/api/v1/admin/streaming/servers/{canonical}"),
                    canonical
                )
            );
            assert_eq!(
                streaming_server_save_path(provider, true).unwrap(),
                (
                    "/api/v1/admin/streaming/servers/test".to_string(),
                    canonical
                )
            );
        }

        for invalid in ["", "demo", "../evil"] {
            assert!(supported_streaming_provider(invalid).is_none());
            assert!(streaming_server_save_path(invalid, false).is_err());
            assert!(streaming_server_save_path(invalid, true).is_err());
        }
    }
}
