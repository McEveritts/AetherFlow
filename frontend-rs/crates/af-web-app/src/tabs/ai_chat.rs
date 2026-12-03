//! FlowAI operations console. Proposals are reviewed exclusively in the inbox.
use crate::state::{app, use_api_when, PeerArea, TabId};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{ActionMenu, Badge, EmptyState};
use af_models::ai_models::{self as ai, ProviderKind};
use af_web_core::api::{ApiClient, ApiError};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

pub(crate) mod catalog;
pub(crate) mod errors;
use catalog::{kind_label_key, provider_label, Catalog};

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
fn new_thread(locale: &str) -> Value {
    json!({"id":format!("{}-{}",js_sys::Date::now(),js_sys::Math::random()),"title":af_web_core::i18n::translate(locale, "New conversation"),"messages":[],"createdAt":js_sys::Date::new_0().to_iso_string().as_string().unwrap_or_default()})
}

fn resolve_ai_chat_endpoint(attach_telemetry: bool, is_admin: bool) -> (&'static str, bool) {
    if attach_telemetry && is_admin {
        ("/api/v1/auth/ai/support", true)
    } else {
        ("/api/v1/auth/ai/chat", false)
    }
}

/// A failed send, kept with the provider it was addressed to.
#[derive(Clone)]
struct Failure {
    error: ApiError,
    provider: String,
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
    fn append(threads: &mut [Value], thread_id: &str, message: &str) -> Option<Self> {
        let thread = threads
            .iter_mut()
            .find(|thread| thread["id"] == thread_id)?;
        let previous_title = thread["title"].clone();
        let messages = thread["messages"].as_array_mut()?;
        let index = messages.len();
        let turn = json!({"role":"user", "text":message});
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
    let catalog_resource = use_api_when(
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
            catalog_resource.data.with(Catalog::parse).or_else(|| {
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
    let provider_tools = NodeRef::<leptos::html::Details>::new();
    let history_tools = NodeRef::<leptos::html::Details>::new();
    let prompts = NodeRef::<leptos::html::Details>::new();
    let transcript = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        active.track();
        let populated = has_messages.get();
        if let Some(details) = provider_tools.get() {
            details.set_open(!populated);
        }
        if let Some(details) = history_tools.get() {
            details.set_open(!populated && threads.with_untracked(|threads| threads.len() > 1));
        }
        if let Some(details) = prompts.get() {
            details.set_open(!populated);
        }
    });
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
    let select_provider = move |id: &str| {
        if !context.can_write_area_untracked(PeerArea::Settings) || provider.get_untracked() == id {
            return;
        }
        provider_catalog.with_untracked(|catalog| {
            let Some(catalog) = catalog.as_ref().filter(|c| c.selectable(id)) else {
                return;
            };
            model.set(
                settings
                    .data
                    .with_untracked(|data| catalog.model_for(data, id)),
            );
            custom_model.set(false);
            provider.set(id.into());
            failure.set(None);
        });
    };
    let provider_models = Memo::new(move |_| {
        let current = provider.get();
        provider_catalog.with(|catalog| {
            catalog
                .as_ref()
                .map(|catalog| catalog.models(&current).to_vec())
                .unwrap_or_default()
        })
    });
    let has_model_options = Memo::new(move |_| provider_models.with(|models| !models.is_empty()));
    let show_custom_model = Memo::new(move |_| {
        let current = model.get();
        let trimmed = current.trim();
        custom_model.get()
            || provider_models.with(|models| !models.iter().any(|entry| entry.id == trimmed))
    });
    let selected_model_option = Memo::new(move |_| {
        if show_custom_model.get() {
            catalog::CUSTOM_MODEL_OPTION.to_string()
        } else {
            model.get().trim().to_string()
        }
    });
    let configure_provider = move |id: &str| {
        if context.is_admin_untracked() && context.can_write_area_untracked(PeerArea::Settings) {
            let target = if id.is_empty() {
                "providers".into()
            } else {
                format!("providers/{id}")
            };
            context.navigate_to_subtab(TabId::Settings, target);
        }
    };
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
        let history = messages.get_untracked();
        let selected_provider = provider.get_untracked();
        let mut body = json!({"message":message,"history":history,"model":selected_model,"provider":selected_provider});
        let (endpoint, attach_telemetry) =
            resolve_ai_chat_endpoint(attach.get_untracked(), context.is_admin_untracked());
        if attach_telemetry {
            let mode = context_mode.get_untracked();
            body["context_mode"] = json!(mode);
            if mode == "full" || mode == "metrics" {
                let metrics = context.metrics.get_untracked();
                let health = service_health(&context.services.get_untracked());
                let mut snapshot = if metrics.is_object() {
                    metrics
                } else {
                    json!({"telemetry":metrics})
                };
                snapshot["service_health"] = health;
                body["metrics_snapshot"] = snapshot;
            }
            if mode == "full" || mode == "logs" {
                body["system_logs"] = json!([]);
            }
        }
        let pending = threads
            .try_update(|threads| PendingTurn::append(threads, &thread_id, &message))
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
            let result = ApiClient.post(endpoint, Some(&body)).await;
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
                Ok(data) => {
                    let reply = data["reply"]
                        .as_str()
                        .or_else(|| data["response"].as_str())
                        .or_else(|| data["content"].as_str())
                        .unwrap_or("The provider returned no response text.");
                    let proposed = data
                        .get("proposed_action")
                        .filter(|v| v.is_object())
                        .cloned()
                        .unwrap_or(Value::Null);
                    let pending = data
                        .get("pending_actions")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .unwrap_or(Value::Null);
                    threads.update(|threads| {if let Some(messages)=threads.iter_mut().find(|t|t["id"]==thread_id).and_then(|t|t["messages"].as_array_mut()) {
                        messages.push(json!({"role":"assistant","text":reply,"payload":proposed,"pending_actions":pending}));
                    }});
                    if proposed.is_object()
                        || pending.as_array().is_some_and(|p| !p.is_empty())
                        || pending.as_u64().is_some_and(|n| n > 0)
                    {
                        let count = pending
                            .as_array()
                            .map(Vec::len)
                            .or_else(|| pending.as_u64().map(|n| n as usize))
                            .unwrap_or(1);
                        if context.is_admin_untracked()
                            && context.can_read_area_untracked(PeerArea::Services)
                        {
                            let services_grant =
                                context.area_revocation_epoch_untracked(PeerArea::Services);
                            context.pending.update(|n| *n = (*n).max(count));
                            if let Ok(data) = ApiClient
                                .get("/api/v1/admin/actions/pending?status=pending&limit=1")
                                .await
                            {
                                if context.pending.try_get_untracked().is_some()
                                    && context.session_epoch.try_get_untracked()
                                        == Some(session_epoch)
                                    && context.server_epoch.try_get_untracked()
                                        == Some(server_epoch)
                                    && context.area_revocation_epoch_untracked(PeerArea::Services)
                                        == services_grant
                                    && context.is_admin_untracked()
                                    && context.can_read_area_untracked(PeerArea::Services)
                                {
                                    if let Some(total) = data["total"].as_u64() {
                                        context.pending.set(total as usize);
                                    }
                                }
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
    view! {
        <section class="af-page af-flowai">
            <header class="af-page-intro">
                <div>
                    <h2 class="af-page-title break-words">{move || {
                        let id = active.get();
                        threads.with(|threads| threads.iter().find(|thread| thread["id"] == id)
                            .filter(|t| t["messages"].as_array().is_some_and(|m| !m.is_empty()))
                            .map(|t| text(t, "title")).filter(|title| !title.trim().is_empty())
                            .unwrap_or_else(|| tt(context, "Tabs.aiHeading")))
                    }}</h2>
                </div>
                <div class="af-actions">
                    <button
                        class="af-btn"
                        data-tone="accent"
                        disabled=move || busy.get()
                        on:click=move |_| {
                            let thread = new_thread(&crate::tabs::l10n::locale(context));
                            active.set(text(&thread, "id"));
                            threads
                                .update(|threads| {
                                    threads.insert(0, thread);
                                    threads.truncate(40);
                                });
                            input.set(String::new());
                            failure.set(None);
                        }
                    >
                        {move || tt(context, "New conversation")}
                    </button>
                </div>
            </header>
            <crate::tabs::settings::ResourceFeedback resource=settings />
            <Show when=move || !context.can_write_area(PeerArea::Settings)>
                <p class="af-notice af-notice-warn" role="status">
                    {move || context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()}
                </p>
            </Show>
            <div class="af-flowai-layout">
                <aside class="af-flowai-tools">
                    <details node_ref=provider_tools class="min-w-0">
                        <summary class="af-disclosure">{move || tt(context, "AiChat.providerAndModel")}</summary>
                        <div class="space-y-4 pt-3">
                            <Show when=move || !context.is_admin()>
                                <p class="text-sm text-slate-400">{move || tt(context, settings.data.with(member_chat_help))}</p>
                            </Show>
                            <Show when=move || !available_providers.with(Vec::is_empty)>
                                <label class="block text-xs text-slate-400 space-y-1.5">
                                    <span>{move || tt(context, "Provider")}</span>
                                    <select class="af-input w-full" prop:value=move || provider.get()
                                        disabled=move || !context.can_write_area(PeerArea::Settings)
                                        on:change=move |event| select_provider(&event_target_value(&event))>
                                        <option value="" disabled selected=move || provider.with(String::is_empty)>{move || tt(context, "AiChat.pickProvider")}</option>
                                        {move || {
                                            let available = available_providers.get();
                                            [ProviderKind::Cli, ProviderKind::Cloud, ProviderKind::Local]
                                                .into_iter()
                                                .filter_map(|kind| {
                                                    let group = available
                                                        .iter()
                                                        .filter(|(_, k)| *k == kind)
                                                        .map(|(id, _)| *id)
                                                        .collect::<Vec<_>>();
                                                    (!group.is_empty()).then(|| view! {
                                                        <optgroup label=move || tt(context, kind_label_key(kind))>
                                                            {group.into_iter().map(|id| view! {
                                                                <option value=id selected=move || provider.get() == id>
                                                                    {move || provider_label(context, id)}
                                                                </option>
                                                            }).collect_view()}
                                                        </optgroup>
                                                    })
                                                })
                                                .collect_view()
                                        }}
                                    </select>
                                </label>
                            </Show>
                            <Show when=move || !provider.with(String::is_empty)>
                                <Show
                                    when=move || has_model_options.get()
                                    fallback=move || view! {
                                        <div class="space-y-1.5">
                                            <label for="flowai-models" class="block text-xs text-slate-400">
                                                {move || tt(context, "Inference model ID")}
                                            </label>
                                            <input
                                                id="flowai-models"
                                                class="af-input w-full font-mono"
                                                autocomplete="off"
                                                disabled=move || !context.can_write_area(PeerArea::Settings)
                                                prop:value=move || model.get()
                                                on:input=move |e| model.set(event_target_value(&e))
                                            />
                                        </div>
                                    }
                                >
                                    <div class="space-y-1.5">
                                        <label for="flowai-models" class="block text-xs text-slate-400">
                                            {move || tt(context, "Inference model ID")}
                                        </label>
                                        <select
                                            id="flowai-models"
                                            class="af-input w-full"
                                            disabled=move || !context.can_write_area(PeerArea::Settings)
                                            prop:value=move || selected_model_option.get()
                                            on:change=move |e| {
                                                let next = event_target_value(&e);
                                                if next == catalog::CUSTOM_MODEL_OPTION {
                                                    custom_model.set(true);
                                                    catalog::focus_element_by_id("flowai-models-custom");
                                                } else {
                                                    custom_model.set(false);
                                                    model.set(next);
                                                }
                                            }
                                        >
                                            {move || {
                                                provider_models
                                                    .get()
                                                    .into_iter()
                                                    .map(|entry| {
                                                        let id = entry.id.clone();
                                                        let selected_id = id.clone();
                                                        let label = catalog::format_model_option(&entry);
                                                        view! {
                                                            <option
                                                                value=id
                                                                selected=move || selected_model_option.get() == selected_id
                                                            >
                                                                {label}
                                                            </option>
                                                        }
                                                    })
                                                    .collect_view()
                                            }}
                                            <option
                                                value=catalog::CUSTOM_MODEL_OPTION
                                                selected=move || show_custom_model.get()
                                            >
                                                {move || tt(context, "FlowAISettings.customModelOption")}
                                            </option>
                                        </select>
                                    </div>
                                    <Show when=move || show_custom_model.get()>
                                        <div class="space-y-1.5">
                                            <label for="flowai-models-custom" class="block text-xs text-slate-400">
                                                {move || tt(context, "FlowAISettings.customModelLabel")}
                                            </label>
                                            <input
                                                id="flowai-models-custom"
                                                class="af-input w-full font-mono"
                                                autocomplete="off"
                                                disabled=move || !context.can_write_area(PeerArea::Settings)
                                                placeholder=move || tt(context, "FlowAISettings.customModelPlaceholder")
                                                prop:value=move || model.get()
                                                on:input=move |e| model.set(event_target_value(&e))
                                            />
                                        </div>
                                    </Show>
                                </Show>
                            </Show>
                            <Show when=move || context.is_admin() && settings.data.with(Value::is_object) && context.can_write_area(PeerArea::Settings)>
                                <button type="button" class="af-btn af-flush-start" data-tone="accent"
                                    on:click=move |_| configure_provider(&provider.get_untracked())>
                                    {move || tt(context, if available_providers.with(Vec::is_empty) { "Configure in Settings" } else { "AI Settings" })}
                                </button>
                            </Show>
                        </div>
                    </details>
                    <details node_ref=history_tools class="min-w-0">
                        <summary class="af-disclosure">{move || tt(context, "Conversation history")}</summary>
                        <p class="text-xs text-slate-400">
                            {move || tt(context, "History saved for your account in this browser.")}
                        </p>
                        <nav
                            aria-label=move || tt(context, "Conversation history")
                            class="max-h-96 overflow-auto"
                        >
                            {move || {
                                threads
                                    .get()
                                    .into_iter()
                                    .map(|thread| {
                                        let id = text(&thread, "id");
                                        let delete_id = id.clone();
                                        let selected = id.clone();
                                        let title = text(&thread, "title");
                                        let menu_name = title.clone();
                                        let full_title = title.clone();
                                        view! {
                                            <div class="flex items-center gap-1 min-w-0">
                                                <button
                                                    class="af-option px-3 py-2.5 text-left text-sm min-w-0 flex-1 truncate"
                                                    title=full_title
                                                    aria-current=move || {
                                                        if active.get() == selected { "true" } else { "false" }
                                                    }
                                                    on:click=move |_| {
                                                        active.set(id.clone());
                                                        failure.set(None);
                                                        if let Some(log) = transcript.get_untracked() {
                                                            let _ = log.focus();
                                                        }
                                                    }
                                                >
                                                    {title}
                                                </button>
                                                <ActionMenu label=Signal::derive(move || {
                                                    tt_with(context, "More actions for {name}", &[("name", &menu_name)])
                                                })>
                                                    <button
                                                        class="af-btn"
                                                        data-tone="danger"
                                                        aria-label=move || tt(context, "Delete conversation")
                                                        disabled=move || busy.get()
                                                        on:click=move |_| {
                                                            threads
                                                                .update(|threads| {
                                                                    threads.retain(|t| t["id"] != delete_id);
                                                                    if threads.is_empty() {
                                                                        threads.push(new_thread(&crate::tabs::l10n::locale(context)));
                                                                    }
                                                                });
                                                            if active.get_untracked() == delete_id {
                                                                active.set(threads.with_untracked(|t| text(&t[0], "id")));
                                                            }
                                                        }
                                                    >
                                                        {move || tt(context, "Delete")}
                                                    </button>
                                                </ActionMenu>
                                            </div>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </nav>
                    </details>
                </aside>
                <div class="af-flowai-chat">
                    <div
                        node_ref=transcript tabindex="-1"
                        aria-live="polite"
                        role="log"
                        aria-label=move || tt(context, "FlowAI conversation")
                        class="af-flowai-transcript space-y-5"
                    >
                        <Show when=move || messages.with(Vec::is_empty)>
                            <EmptyState
                                title="Start an operations conversation"
                                description=Signal::derive(move || if provider_ready.get() {
                                    "Choose a diagnostic prompt or ask about your infrastructure."
                                } else if context.is_admin() {
                                    "AiChat.chooseProvider"
                                } else {
                                    "AiChat.pickProvider"
                                }.to_string())
                            />
                        </Show>
                        {move || {
                            messages
                                .get()
                                .into_iter()
                                .map(|message| {
                                    let own = message["role"] == "user";
                                    let author = if own { "You" } else { "FlowAI" };
                                    let proposal = message["payload"].clone();
                                    let pending = message["pending_actions"].clone();
                                    let has_actions = proposal.is_object()
                                        || pending.as_array().is_some_and(|v| !v.is_empty())
                                        || pending.as_u64().is_some_and(|n| n > 0);
                                    view! {
                                        <article class="min-w-0 max-w-full">
                                            <p class="text-sm font-semibold mb-1"
                                                class:text-slate-400=own class:text-indigo-300=!own>
                                                {move || tt(context, author)}
                                            </p>
                                            <af_web_ui::MarkdownView
                                                source=text(&message, "text")
                                                class="break-words overflow-x-auto"
                                            />
                                            {has_actions
                                                .then(|| {
                                                    view! {
                                                        <div
                                                            role="status"
                                                            class="mt-4 af-notice af-notice-warn space-y-3"
                                                        >
                                                            <Badge label="HUMAN APPROVAL REQUIRED" tone="warning" />
                                                            <p class="text-sm text-slate-300">
                                                                {move || tt(
                                                                    context,
                                                                    "Review the current action status, parameters and risk in Approval Inbox before execution.",
                                                                )}
                                                            </p>
                                                            <details class="text-slate-300">
                                                                <summary class="af-disclosure">
                                                                    {move || tt(context, "Inspect proposal")}
                                                                </summary>
                                                                <pre class="af-code p-3 mt-2 text-xs whitespace-pre-wrap break-all">
                                                                    {serde_json::to_string_pretty(
                                                                            &json!({"proposal":proposal,"pending_actions":pending}),
                                                                        )
                                                                        .unwrap_or_default()}
                                                                </pre>
                                                            </details>
                                                            <div class="af-actions">
                                                                <button
                                                                    class="af-btn"
                                                                    data-tone="accent"
                                                                    on:click=move |_| context.select_tab(TabId::Inbox)
                                                                >
                                                                    {move || tt(context, "Review in Approval Inbox")}
                                                                </button>
                                                            </div>
                                                        </div>
                                                    }
                                                })}
                                        </article>
                                    }
                                })
                                .collect_view()
                        }}
                        <Show when=move || busy.get()>
                            <p role="status" class="text-sm text-slate-400 animate-pulse">
                                {move || tt(context, "FlowAI is analyzing…")}
                            </p>
                        </Show>
                    </div>
                    {move || {
                        failure
                            .get()
                            .map(|failed| {
                                let Failure { error, provider } = failed;
                                let configurable = error
                                    .code
                                    .as_deref()
                                    .and_then(errors::error_key)
                                    .is_some();
                                let detail = errors::detail(&error);
                                let target = provider.clone();
                                let name = provider.clone();
                                view! {
                                    <div class="af-notice af-notice-danger space-y-2">
                                        <p role="alert">
                                            {move || errors::user_message(context, &error, &provider)}
                                        </p>
                                        {detail.map(|detail| view! {
                                            <pre class="af-code p-3 text-xs whitespace-pre-wrap break-all">{detail}</pre>
                                        })}
                                        <Show when=move || configurable
                                            && context.is_admin()
                                            && context.can_write_area(PeerArea::Settings)>
                                            <div class="af-actions">
                                                <button
                                                    type="button"
                                                    class="af-btn"
                                                    data-tone="accent"
                                                    on:click={
                                                        let target = target.clone();
                                                        move |_| configure_provider(&target)
                                                    }
                                                >
                                                    {
                                                        let name = name.clone();
                                                        move || tt_with(
                                                            context,
                                                            "AiChat.configureProvider",
                                                            &[("provider", &provider_label(context, &name))],
                                                        )
                                                    }
                                                </button>
                                            </div>
                                        </Show>
                                    </div>
                                }
                            })
                    }}
                    <details node_ref=prompts hidden=move || !provider_ready.get()>
                        <summary class="af-disclosure">{move || tt(context, "AiChat.diagnosticPrompts")}</summary>
                        <div class="af-flowai-prompts">
                            {[
                                "Analyze CPU & Memory Pressure",
                                "Inspect Failing Systemd Units",
                                "Summarize Storage & Quotas",
                                "Audit Recent Security Events",
                            ]
                                .into_iter()
                                .zip([
                                    "Analyze CPU, memory and disk use and identify resource bottlenecks.",
                                    "Review running services and identify failed or degraded units that need attention.",
                                    "Review storage capacity, quota use and media pipeline bottlenecks.",
                                    "Summarize recent security events and identify any that need investigation.",
                                ])
                                .map(|(label, prompt)| {
                                    view! {
                                        <button
                                            class="af-btn"
                                            disabled=move || {
                                                busy.get() || !provider_ready.get() || !valid_model(&model.get())
                                            }
                                            title=move || {
                                                context
                                                    .area_block_reason(
                                                        crate::state::PeerArea::Settings,
                                                        true,
                                                    )
                                                    .unwrap_or_default()
                                            }
                                            on:click=move |_| { input.set(tt(context, prompt)); send.run(()); }
                                        >
                                            {move || tt(context, label)}
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </details>
                    <Show when=move || context.can_write_area(PeerArea::Settings)
                        && has_messages.get() && settings.data.with(Value::is_object) && provider.with(String::is_empty)>
                        <p class="text-sm text-slate-400">{move || tt(context, if context.is_admin() { "AiChat.chooseProvider" } else { "AiChat.pickProvider" })}</p>
                    </Show>
                    <form
                        class="af-flowai-compose"
                        on:submit=move |e| {
                            e.prevent_default();
                            send.run(());
                        }
                    >
                        <textarea
                            class="af-input w-full"
                            rows="3"
                            aria-label=move || tt(context, "Message FlowAI")
                            placeholder=move || tt(context, "Ask FlowAI…")
                            prop:value=move || input.get()
                            on:input=move |e| input.set(event_target_value(&e))
                            on:keydown=move |e: web_sys::KeyboardEvent| {
                                if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
                                    e.prevent_default();
                                    send.run(());
                                }
                            }
                        ></textarea>
                        <div class="af-flowai-send">
                            <span class="text-xs text-slate-400">{move || tt(context, "Enter to send · Shift+Enter for a new line")}</span>
                            <button
                                type="submit"
                                class="af-btn-primary"
                                disabled=move || {
                                    busy.get()
                                        || input.get().trim().is_empty()
                                        || !provider_ready.get() || !valid_model(&model.get())
                                }
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Settings, true)
                                        .unwrap_or_default()
                                }
                            >
                                {move || tt(context, "Send")}
                            </button>
                        </div>
                    </form>
                    <Show when=move || context.is_admin() && provider_ready.get()>
                        <div class="af-flowai-context">
                            <label class="flex gap-2 items-center">
                                <input
                                    type="checkbox"
                                    prop:checked=move || attach.get()
                                    on:change=move |e| attach.set(context.is_admin() && event_target_checked(&e))
                                />
                                {move || tt(context, "Attach live telemetry and service health")}
                            </label>
                            <label>
                                {move || tt(context, "Context ")}
                                <select
                                    class="af-input"
                                    disabled=move || !attach.get()
                                    prop:value=move || context_mode.get()
                                    on:change=move |e| context_mode.set(event_target_value(&e))
                                >
                                    <option value="full">
                                        {move || tt(context, "Metrics + recent events")}
                                    </option>
                                    <option value="metrics">
                                        {move || tt(context, "Metrics only")}
                                    </option>
                                    <option value="logs">
                                        {move || tt(context, "Recent events only")}
                                    </option>
                                </select>
                            </label>
                        </div>
                    </Show>
                </div>
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests;
