//! FlowAI operations console. Proposals are reviewed exclusively in the inbox.
use crate::shell::pending_total;
use crate::state::{app, use_api_typed_when, use_api_when, PeerArea, TabId};
use crate::tabs::typed_feedback::DecodeFeedback;
use af_models::ai_models::{self as ai, AiCatalog, ProviderKind};
use af_models::api_assistant::{AiChatReply, AiChatRequest, ChatMessage};
use af_models::api_notifications::PendingActionsPage;
use af_models::SystemMetrics;
use af_web_core::api::{json_body, ApiClient, ApiError};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

pub(crate) mod catalog;
mod composer;
pub(crate) mod errors;
mod header;
mod message;
mod model_picker;
mod sidebar;
pub(crate) mod state;
mod transcript;
mod welcome;
use catalog::Catalog;
use state::{ChatState, Failure};

/// `(provider id, label, settings field a `providers/<id>` deep link focuses)`.
pub(super) const PROVIDERS: [(&str, &str, &str); 9] = [
    (ai::PROVIDER_GEMINI, "Google Gemini", "geminiApiKey"),
    (
        ai::PROVIDER_ANTHROPIC,
        "Anthropic Claude",
        "anthropicApiKey",
    ),
    (ai::PROVIDER_OPENAI, "OpenAI", "openaiApiKey"),
    (ai::PROVIDER_OLLAMA, "Ollama", "ollamaEndpoint"),
    (ai::PROVIDER_LM_STUDIO, "LM Studio", "lmStudioEndpoint"),
    (
        ai::PROVIDER_ANTHROPIC_LOCAL,
        "Anthropic-compatible",
        "anthropicEndpoint",
    ),
    (
        ai::PROVIDER_CLAUDE_CLI,
        "Claude Code CLI",
        "claudeCliEnabled",
    ),
    (ai::PROVIDER_CODEX_CLI, "Codex CLI", "codexCliEnabled"),
    (ai::PROVIDER_GEMINI_ACP, "Gemini (ACP)", "geminiAcpEnabled"),
];

fn is_local_provider(provider: &str) -> bool {
    ai::provider_info(provider).is_some_and(|info| info.kind == ProviderKind::Local)
}

fn provider_selectable(settings: &Value, provider: &str, admin: bool) -> bool {
    let Some((_, _, field)) = PROVIDERS.iter().find(|(id, _, _)| *id == provider) else {
        return false;
    };
    if !settings.is_object() {
        return false;
    }
    if let Some(ids) = settings[if admin {
        "configuredAiProviders"
    } else {
        "permittedAiProviders"
    }]
    .as_array()
    {
        return ids.iter().any(|id| id == provider);
    }
    // Older peers do not report capabilities and have no CLI providers. Their
    // member settings are redacted, so only the chat endpoint can decide access
    // on those peers.
    if ai::provider_info(provider).is_some_and(|info| info.kind == ProviderKind::Cli) {
        return false;
    }
    if !admin {
        return true;
    }
    let value = settings[*field].as_str().unwrap_or_default().trim();
    if !value.is_empty()
        && (provider != ai::PROVIDER_ANTHROPIC_LOCAL
            || value.trim_end_matches('/') != "https://api.anthropic.com")
    {
        return true;
    }
    // A selected local runtime can use its built-in loopback endpoint.
    if is_local_provider(provider) {
        let configured_model = settings["aiModel"].as_str().unwrap_or_default().trim();
        return settings["localProvider"] == provider
            || settings["localRuntime"] == provider
            || configured_model.split(':').next() == Some(provider);
    }
    false
}

pub(super) fn member_chat_help(settings: &Value) -> &'static str {
    match settings["permittedAiProviders"].as_array() {
        Some(providers)
            if providers.iter().any(|id| {
                id.as_str()
                    .and_then(ai::provider_info)
                    .is_some_and(|info| info.kind != ProviderKind::Local)
            }) =>
        {
            "AiChat.memberCloud"
        }
        Some(_) => "AiChat.memberLocal",
        None => "AiChat.memberChat",
    }
}
fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}
/// Whether `model` can be sent or saved: the model-id charset, and not a
/// provider id or locality alias.
pub(super) fn valid_model(model: &str) -> bool {
    let model = model.trim();
    ai::is_valid_model_id(model) && !ai::is_provider_alias(model)
}
/// The model to assume when settings name a provider without a usable model.
fn default_model(settings: &Value, provider: &str) -> String {
    if let Some(model) = ai::default_model_for(provider) {
        return model.into();
    }
    catalog::configured_local_model(settings, provider).unwrap_or_else(|| {
        match provider {
            ai::PROVIDER_OLLAMA => "llama3.2:latest",
            ai::PROVIDER_LM_STUDIO => "qwen2.5-coder-7b-instruct",
            // An Anthropic-compatible server has no conventional model.
            _ => "",
        }
        .into()
    })
}
/// The effective provider and model according to the settings alone.
fn configured_selection(settings: &Value) -> (String, String) {
    let raw = text(settings, "aiModel").trim().to_string();
    let local = text(settings, "localModel").trim().to_string();
    let explicit = text(settings, "aiProvider");
    if ai::provider_info(&explicit).is_some() {
        let model = if is_local_provider(&explicit) {
            catalog::configured_local_model(settings, &explicit)
        } else {
            None
        };
        let model = model.unwrap_or_else(|| {
            if valid_model(&raw) && ai::model_matches_provider(&explicit, &raw) {
                raw.clone()
            } else {
                default_model(settings, &explicit)
            }
        });
        return (explicit, model);
    }
    let runtime = text(settings, "localProvider");
    let runtime = if runtime.is_empty() {
        text(settings, "localRuntime")
    } else {
        runtime
    };
    for runtime in ["ollama", "lm-studio", "anthropic-local"] {
        if raw == runtime || raw.starts_with(&format!("{runtime}:")) {
            let model = raw.strip_prefix(&format!("{runtime}:")).unwrap_or("");
            return (
                runtime.to_string(),
                if valid_model(&local) {
                    local
                } else if valid_model(model) {
                    model.to_string()
                } else {
                    default_model(settings, runtime)
                },
            );
        }
    }
    let cloud = if !valid_model(&raw) {
        Some(ai::PROVIDER_GEMINI)
    } else {
        ai::cloud_provider_for_model(&raw)
    };
    let provider = if let Some(provider) = cloud {
        provider
    } else if is_local_provider(&runtime) {
        &runtime
    } else if !text(settings, "anthropicEndpoint").is_empty()
        && text(settings, "anthropicEndpoint") != "https://api.anthropic.com"
    {
        "anthropic-local"
    } else if !text(settings, "ollamaEndpoint").is_empty()
        && text(settings, "ollamaEndpoint") != "http://localhost:11434"
    {
        "ollama"
    } else if !text(settings, "lmStudioEndpoint").is_empty() {
        "lm-studio"
    } else {
        "ollama"
    };
    let selected_model = if cloud.is_none() && valid_model(&local) {
        local
    } else if valid_model(&raw) {
        raw
    } else {
        default_model(settings, provider)
    };
    (provider.to_string(), selected_model)
}
fn now_iso() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::new_0()
            .to_iso_string()
            .as_string()
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        String::new()
    }
}

fn new_thread(locale: &str) -> Value {
    json!({"id":format!("{}-{}",js_sys::Date::now(),js_sys::Math::random()),"title":af_web_core::i18n::translate(locale, "New conversation"),"messages":[],"createdAt":now_iso()})
}

fn resolve_ai_chat_endpoint(attach_telemetry: bool, is_admin: bool) -> (&'static str, bool) {
    if attach_telemetry && is_admin {
        ("/api/v1/auth/ai/support", true)
    } else {
        ("/api/v1/auth/ai/chat", false)
    }
}

/// The earlier turns as the server reads them. A stored turn also keeps display
/// data (its model, time and proposal), which stays in the browser.
fn chat_history(messages: &[Value]) -> Vec<ChatMessage> {
    messages
        .iter()
        .map(|message| ChatMessage {
            role: text(message, "role"),
            text: text(message, "text"),
        })
        .collect()
}

/// What an attached snapshot tells the model. Before the first sample arrives
/// every reading is zero, which must not be passed on as an idle server.
fn metrics_snapshot(metrics: &SystemMetrics, service_health: Value) -> Value {
    let mut snapshot = if *metrics == SystemMetrics::default() {
        json!({"telemetry": null})
    } else {
        json!(metrics)
    };
    snapshot["service_health"] = service_health;
    snapshot
}

/// The stored assistant turn for one answer.
fn assistant_turn(reply: &AiChatReply, at: &str, model: &str, provider: &str) -> Value {
    let body = if reply.reply.trim().is_empty() {
        "The provider returned no response text."
    } else {
        &reply.reply
    };
    json!({
        "role": "assistant",
        "text": body,
        "payload": reply.proposed_action,
        "at": at,
        "model": model,
        "provider": provider,
    })
}

/// Only one send can be pending. Its origin and append position identify the
/// optimistic turn even if the operator selects a different conversation or
/// starts a newer composer draft while the request is in flight.
#[derive(Clone)]
struct PendingTurn {
    thread_id: String,
    index: usize,
    turn: Value,
    previous_title: Value,
}

impl PendingTurn {
    fn append(threads: &mut [Value], thread_id: &str, message: &str, at: &str) -> Option<Self> {
        let thread = threads
            .iter_mut()
            .find(|thread| thread["id"] == thread_id)?;
        let previous_title = thread["title"].clone();
        let messages = thread["messages"].as_array_mut()?;
        let index = messages.len();
        let turn = json!({"role":"user", "text":message, "at":at});
        messages.push(turn.clone());
        if index == 0 {
            thread["title"] = json!(message.chars().take(64).collect::<String>());
        }
        Some(Self {
            thread_id: thread_id.into(),
            index,
            turn,
            previous_title,
        })
    }

    fn rollback(&self, threads: &mut [Value]) {
        let Some(thread) = threads
            .iter_mut()
            .find(|thread| thread["id"] == self.thread_id)
        else {
            return;
        };
        let Some(messages) = thread["messages"].as_array_mut() else {
            return;
        };
        if messages.get(self.index) != Some(&self.turn) {
            return;
        }
        messages.remove(self.index);
        if messages.is_empty() {
            thread["title"] = self.previous_title.clone();
        }
    }
}

// Administrator service payloads include API keys. Only health fields may leave
// the console when the operator attaches telemetry to an inference request.
fn service_health(value: &Value) -> Value {
    let entries = value.as_array().cloned().unwrap_or_else(|| {
        value
            .as_object()
            .map(|entries| {
                entries
                    .iter()
                    .filter(|(_, v)| v.is_object())
                    .map(|(name, service)| {
                        let mut service = service.clone();
                        if service["name"].is_null() {
                            service["name"] = json!(name);
                        }
                        service
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    json!(entries
        .into_iter()
        .map(|service| {
            let mut health = json!({});
            for key in [
                "id",
                "name",
                "status",
                "health",
                "cpu",
                "memory",
                "uptime",
                "version",
                "degraded_components",
            ] {
                if let Some(value) = service.get(key) {
                    health[key] = value.clone();
                }
            }
            health
        })
        .collect::<Vec<_>>())
}
#[component]
pub fn AiChatTab() -> impl IntoView {
    let context = app();
    let settings = use_api_when(
        Signal::derive(move || context.can_read_area(PeerArea::Settings)),
        Signal::derive(|| "/api/v1/auth/settings".to_string()),
    );
    let catalog_resource = use_api_typed_when::<Option<AiCatalog>>(
        Signal::derive(move || context.can_read_area(PeerArea::Settings)),
        Signal::derive(|| "/api/v1/auth/ai/catalog".to_string()),
    );
    // The live catalog, or what the settings imply when the server has none.
    // `None` while either is still loading, so a selection is never made twice.
    let provider_catalog = Memo::new(move |_| {
        let admin = context.is_admin();
        settings.data.with(|data| {
            if !data.is_object() {
                return None;
            }
            catalog_resource
                .data
                .with(|catalog| catalog.as_ref().map(Catalog::from_api))
                .or_else(|| {
                    (!catalog_resource.loading.get()).then(|| Catalog::fallback(data, admin))
                })
        })
    });
    let user_id = context.user.with_untracked(|u| {
        u.as_ref()
            .and_then(|u| u.get("id"))
            .filter(|id| !id.is_null())
            .map(|id| {
                id.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| id.to_string())
            })
            .unwrap_or_default()
    });
    let server_storage_key = move |server_id: Option<&str>| match server_id {
        Some(id) if !id.is_empty() => format!("aetherflow-ai-sessions:{user_id}:{id}"),
        _ => format!("aetherflow-ai-sessions:{user_id}"),
    };
    let load_threads_for_key = move |key: &str| {
        let cached = web_sys::window()
            .and_then(|window| window.session_storage().ok().flatten())
            .and_then(|storage| storage.get_item(key).ok().flatten())
            .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t["id"].is_string() && t["messages"].is_array())
            .take(40)
            .collect::<Vec<_>>();
        if cached.is_empty() {
            vec![new_thread(&crate::tabs::l10n::locale(context))]
        } else {
            cached
        }
    };
    let initial_key = server_storage_key(context.active_server_id.get_untracked().as_deref());
    let storage_key = RwSignal::new(initial_key.clone());
    let owner_epoch = af_web_core::api::current_auth_epoch();
    let initial = load_threads_for_key(&initial_key);
    let active = RwSignal::new(text(&initial[0], "id"));
    let threads = RwSignal::new(initial);
    let pending_turn = StoredValue::new(None::<(u64, PendingTurn)>);
    on_cleanup(move || {
        if let Some((_, pending)) = pending_turn.get_value() {
            // Persist the rollback here: the normal persistence effect will be
            // disposed with the view and must not leave a failed optimistic turn.
            if let Some(value) = threads.try_update(|threads| {
                pending.rollback(threads);
                serde_json::to_string(threads).unwrap_or_default()
            }) {
                if af_web_core::api::current_auth_epoch() == owner_epoch {
                    if let Some(storage) =
                        web_sys::window().and_then(|window| window.session_storage().ok().flatten())
                    {
                        if let Some(key) = storage_key.try_get_untracked() {
                            let _ = storage.set_item(&key, &value);
                        }
                    }
                }
            }
        }
    });
    let input = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let send_ticket = RwSignal::new(0u64);
    let failure = RwSignal::new(None::<Failure>);
    let provider = RwSignal::new(String::new());
    let model = RwSignal::new(String::new());
    let custom_model = RwSignal::new(false);
    let initialized = RwSignal::new(false);
    let rollback_pending = move || {
        if let Some((_, pending)) = pending_turn.get_value() {
            pending_turn.set_value(None);
            threads.update(|threads| pending.rollback(threads));
        }
    };
    let last_server_epoch = RwSignal::new(context.server_epoch.get_untracked());
    Effect::new(move |_| {
        let next_epoch = context.server_epoch.get();
        if next_epoch == last_server_epoch.get_untracked() {
            return;
        }
        last_server_epoch.set(next_epoch);
        send_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        rollback_pending();
        let next_key = server_storage_key(context.active_server_id.get_untracked().as_deref());
        let next_threads = load_threads_for_key(&next_key);
        storage_key.set(next_key);
        active.set(text(&next_threads[0], "id"));
        threads.set(next_threads);
        custom_model.set(false);
        initialized.set(false);
        busy.set(false);
        failure.set(None);
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        send_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        rollback_pending();
        busy.set(false);
        custom_model.set(false);
        initialized.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            send_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            rollback_pending();
            busy.set(false);
        }
    });
    let attach = RwSignal::new(context.is_admin());
    Effect::new(move |_| {
        if !context.is_admin() {
            attach.set(false);
        }
    });
    let context_mode = RwSignal::new("full".to_string());
    let messages = Memo::new(move |_| {
        let id = active.get();
        threads.with(|threads| {
            threads
                .iter()
                .find(|t| t["id"] == id)
                .and_then(|t| t["messages"].as_array().cloned())
                .unwrap_or_default()
        })
    });
    let has_messages = Memo::new(move |_| messages.with(|messages| !messages.is_empty()));
    let transcript = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        let Some(catalog) = provider_catalog.get() else {
            provider.set(String::new());
            model.set(String::new());
            custom_model.set(false);
            initialized.set(false);
            return;
        };
        if !initialized.get_untracked() || !catalog.selectable(&provider.get_untracked()) {
            let preferred = catalog.default_provider.clone();
            if catalog.selectable(&preferred) {
                model.set(
                    settings
                        .data
                        .with_untracked(|data| catalog.model_for(data, &preferred)),
                );
                provider.set(preferred);
            } else {
                // The operator chooses before sending a conversation to a different provider.
                provider.set(String::new());
                model.set(String::new());
            }
            custom_model.set(false);
            initialized.set(true);
        }
    });
    let provider_ready = Memo::new(move |_| {
        let id = provider.get();
        provider_catalog.with(|catalog| catalog.as_ref().is_some_and(|c| c.selectable(&id)))
            && context.can_write_area(PeerArea::Settings)
    });
    let available_providers = Memo::new(move |_| {
        provider_catalog.with(|catalog| {
            catalog
                .iter()
                .flat_map(|catalog| &catalog.providers)
                .filter(|provider| provider.selectable)
                .map(|provider| (provider.id, provider.kind))
                .collect::<Vec<_>>()
        })
    });
    let select_provider = Callback::new(move |id: String| {
        if !context.can_write_area_untracked(PeerArea::Settings) || provider.get_untracked() == id {
            return;
        }
        provider_catalog.with_untracked(|catalog| {
            let Some(catalog) = catalog.as_ref().filter(|c| c.selectable(&id)) else {
                return;
            };
            model.set(
                settings
                    .data
                    .with_untracked(|data| catalog.model_for(data, &id)),
            );
            custom_model.set(false);
            provider.set(id.clone());
            failure.set(None);
        });
    });
    let configure_provider = Callback::new(move |id: String| {
        if context.is_admin_untracked() && context.can_write_area_untracked(PeerArea::Settings) {
            let target = if id.is_empty() {
                "providers".into()
            } else {
                format!("providers/{id}")
            };
            context.navigate_to_subtab(TabId::Settings, target);
        }
    });
    let new_conversation = Callback::new(move |(): ()| {
        let thread = new_thread(&crate::tabs::l10n::locale(context));
        active.set(text(&thread, "id"));
        threads.update(|threads| {
            threads.insert(0, thread);
            threads.truncate(40);
        });
        input.set(String::new());
        failure.set(None);
    });
    let select_conversation = Callback::new(move |id: String| {
        // An empty thread collapses the log to zero height, so it never takes
        // focus: the request is left on it for the transcript's welcome-focus
        // guard, which moves focus into the welcome view once it has mounted.
        let to_welcome = !busy.get_untracked()
            && threads.with_untracked(|threads| transcript::is_empty_thread(threads, &id));
        let log = transcript.get_untracked();
        if let Some(log) = log.as_ref().filter(|_| to_welcome) {
            let _ = log.set_attribute(transcript::SELECT_WELCOME_FOCUS_ATTR, "true");
        }
        active.set(id);
        failure.set(None);
        if let Some(log) = log.filter(|_| !to_welcome) {
            let _ = log.focus();
        }
    });
    let delete_conversation = Callback::new(move |id: String| {
        threads.update(|threads| {
            threads.retain(|t| t["id"] != id);
            if threads.is_empty() {
                threads.push(new_thread(&crate::tabs::l10n::locale(context)));
            }
        });
        if active.get_untracked() == id {
            active.set(threads.with_untracked(|t| text(&t[0], "id")));
        }
    });
    Effect::new(move |_| {
        let value = threads.get();
        let key = storage_key.get();
        if let Some(storage) =
            web_sys::window().and_then(|window| window.session_storage().ok().flatten())
        {
            let _ = storage.set_item(&key, &serde_json::to_string(&value).unwrap_or_default());
        }
    });
    let send = Callback::new(move |(): ()| {
        let message = input.get_untracked().trim().to_string();
        let selected_model = model.get_untracked().trim().to_string();
        if busy.get_untracked()
            || message.is_empty()
            || !provider_ready.get_untracked()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        if !valid_model(&selected_model) {
            failure.set(Some(Failure {
                error: ApiError {
                    status: 0,
                    code: None,
                    message: "Specify an inference model ID; provider aliases are not models."
                        .into(),
                },
                provider: provider.get_untracked(),
            }));
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        send_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = send_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Settings,
            true,
            false,
            send_ticket,
            ticket,
        );
        let thread_id = active.get_untracked();
        let history = messages.with_untracked(|messages| chat_history(messages));
        let selected_provider = provider.get_untracked();
        let (endpoint, attach_telemetry) =
            resolve_ai_chat_endpoint(attach.get_untracked(), context.is_admin_untracked());
        let mut request = AiChatRequest {
            message: message.clone(),
            history,
            model: selected_model.clone(),
            provider: selected_provider.clone(),
            ..Default::default()
        };
        if attach_telemetry {
            let mode = context_mode.get_untracked();
            if mode == "full" || mode == "metrics" {
                request.metrics_snapshot = Some(metrics_snapshot(
                    &untrack(|| context.typed_metrics()),
                    service_health(&json!(context.services.get_untracked())),
                ));
            }
            if mode == "full" || mode == "logs" {
                request.system_logs = Some(json!([]));
            }
            request.context_mode = Some(mode);
        }
        let user_at = now_iso();
        let pending = threads
            .try_update(|threads| PendingTurn::append(threads, &thread_id, &message, &user_at))
            .flatten();
        let Some(pending) = pending else {
            return;
        };
        pending_turn.set_value(Some((ticket, pending.clone())));
        input.set(String::new());
        busy.set(true);
        failure.set(None);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, send_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post_typed::<AiChatReply>(endpoint, Some(&json_body(&request)))
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            if pending_turn
                .try_with_value(|slot| slot.as_ref().is_some_and(|(id, _)| *id == ticket))
                .unwrap_or(false)
            {
                pending_turn.set_value(None);
            }
            busy_guard.release();
            match result {
                Ok(reply) => {
                    let turn =
                        assistant_turn(&reply, &now_iso(), &selected_model, &selected_provider);
                    threads.update(|threads| {
                        if let Some(messages) = threads
                            .iter_mut()
                            .find(|t| t["id"] == thread_id)
                            .and_then(|t| t["messages"].as_array_mut())
                        {
                            messages.push(turn);
                        }
                    });
                    if reply.proposed_action.is_some()
                        && context.is_admin_untracked()
                        && context.can_read_area_untracked(PeerArea::Services)
                    {
                        let services_grant =
                            context.area_revocation_epoch_untracked(PeerArea::Services);
                        context.pending.update(|n| *n = (*n).max(1));
                        let page = ApiClient
                            .get_typed::<PendingActionsPage>(
                                "/api/v1/admin/actions/pending?status=pending&limit=1",
                            )
                            .await;
                        if context.pending.try_get_untracked().is_some()
                            && context.session_epoch.try_get_untracked() == Some(session_epoch)
                            && context.server_epoch.try_get_untracked() == Some(server_epoch)
                            && context.area_revocation_epoch_untracked(PeerArea::Services)
                                == services_grant
                            && context.is_admin_untracked()
                            && context.can_read_area_untracked(PeerArea::Services)
                        {
                            match page.and_then(|page| pending_total(&page)) {
                                Ok(total) => context.pending.set(total),
                                Err(error) => context.report_mismatch(&error),
                            }
                        }
                    }
                }
                Err(error) => {
                    // Roll back the origin even when another conversation is
                    // active or the composer already contains a newer edit.
                    threads.update(|threads| pending.rollback(threads));
                    failure.set(Some(Failure {
                        error,
                        provider: selected_provider,
                    }));
                    if active.get_untracked() == thread_id
                        && input.with_untracked(|s| s.trim().is_empty())
                    {
                        input.set(message);
                    }
                }
            }
        });
    });
    let now = RwSignal::new(sidebar::current_time_and_offset().0);
    #[cfg(target_arch = "wasm32")]
    {
        let clock = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
            60_000,
            move || {
                let _ = now.try_set(sidebar::current_time_and_offset().0);
            },
        )));
        on_cleanup(move || {
            let _ = clock.try_update_value(Option::take);
        });
    }
    let state = ChatState {
        context,
        settings,
        provider_catalog,
        catalog_loaded: state::catalog_loaded_memo(settings, provider_catalog),
        threads,
        active,
        messages,
        has_messages,
        input,
        busy,
        failure,
        provider,
        model,
        custom_model,
        attach,
        context_mode,
        provider_ready,
        available_providers,
        transcript,
        now,
        send,
        select_provider,
        configure_provider,
        new_conversation,
        select_conversation,
        delete_conversation,
    };
    let drawer_open = RwSignal::new(false);
    let drawer_toggle = NodeRef::<leptos::html::Button>::new();
    view! {
        <section class="af-page af-flowai" data-ui="v2">
            <div class="af-v2-flowai-banners">
                <crate::tabs::settings::ResourceFeedback resource=settings />
                <DecodeFeedback resource=catalog_resource />
                <Show when=move || !context.can_write_area(PeerArea::Settings)>
                    <p class="af-notice af-notice-warn af-v2-flowai-notice" role="status">
                        {move || context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()}
                    </p>
                </Show>
            </div>
            <div class="af-v2-flowai-frame">
                <sidebar::ConversationPanel
                    state=state
                    drawer_open=drawer_open
                    drawer_toggle=drawer_toggle
                />
                <div
                    class="af-v2-chat"
                    data-empty=move || (!has_messages.get() && !busy.get()).then_some("true")
                >
                    <header::ChatHeader
                        state=state
                        drawer_open=drawer_open
                        drawer_toggle=drawer_toggle
                    />
                    <div class="af-v2-chat-scroll af-v2-scroll">
                        <div class="af-v2-chat-content">
                            <transcript::Transcript state=state />
                            <transcript::FailureNotice state=state />
                        </div>
                    </div>
                    <div class="af-v2-chat-dock">
                        <composer::Composer state=state />
                    </div>
                </div>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests;
