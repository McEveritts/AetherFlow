//! Settings → FlowAI: the default assistant, and one row per provider.
use super::*;
use crate::tabs::ai_chat::catalog::{kind_label_key, provider_label, Catalog};
use crate::tabs::ai_chat::errors;
use crate::tabs::l10n::{fmt_or_dash, fmt_time, ActionMenu, Badge};
use af_models::ai_models::{
    cloud_provider_for_model, model_matches_provider, provider_info, ProviderKind,
    PROVIDERS as PROVIDER_INFO, PROVIDER_ANTHROPIC, PROVIDER_ANTHROPIC_LOCAL, PROVIDER_CLAUDE_CLI,
    PROVIDER_CODEX_CLI, PROVIDER_GEMINI, PROVIDER_GEMINI_ACP, PROVIDER_LM_STUDIO, PROVIDER_OLLAMA,
    PROVIDER_OPENAI,
};
use af_web_core::api::ApiError;
use std::collections::{BTreeMap, BTreeSet};

mod default_assistant;
pub(super) use default_assistant::blocks_save;
use default_assistant::*;
mod keys;
use keys::*;
mod member;
use member::*;
mod payload;
use payload::*;
mod rows;
use rows::*;
mod status;
use status::*;

const STATUS_PATH: &str = "/api/v1/admin/ai/providers/status";
/// Saved settings whose change makes the server's provider answers stale.
const AI_FIELDS: [&str; 14] = [
    "aiProvider",
    "aiModel",
    "localProvider",
    "localModel",
    "geminiApiKey",
    "openaiApiKey",
    "anthropicApiKey",
    "anthropicEndpoint",
    "ollamaEndpoint",
    "lmStudioEndpoint",
    "geminiAcpAgent",
    "claudeCliEnabled",
    "codexCliEnabled",
    "geminiAcpEnabled",
];

/// The result of one "Test", kept with the request it describes.
#[derive(Clone)]
struct TestOutcome {
    payload: Value,
    error: Option<ApiError>,
}

/// Everything the provider rows share. Reading methods subscribe to the draft
/// and server resources.
#[derive(Clone, Copy)]
struct Panel {
    /// Captured at mount: click handlers have no reactive owner to look it up in.
    context: crate::state::AppContext,
    draft: JsonDraft,
    status: ApiResource,
    catalog: ApiResource,
    /// The unmodified settings payload: key mask suffixes and the capability list.
    server: ApiResource,
    expanded: RwSignal<BTreeSet<&'static str>>,
    testing: RwSignal<Option<&'static str>>,
    results: RwSignal<BTreeMap<&'static str, TestOutcome>>,
    test_ticket: RwSignal<u64>,
}

impl Panel {
    fn entry(self, provider: &str) -> Value {
        self.status
            .data
            .with(|status| status_entry(status, provider))
    }

    fn catalog(self) -> Catalog {
        self.catalog
            .data
            .with(Catalog::parse)
            .unwrap_or_else(|| Catalog::fallback(&draft_value(self.draft), true))
    }

    fn catalog_untracked(self) -> Catalog {
        self.catalog
            .data
            .with_untracked(Catalog::parse)
            .unwrap_or_else(|| {
                let value = self
                    .draft
                    .with_untracked(|d| d.value().unwrap_or(Value::Null));
                Catalog::fallback(&value, true)
            })
    }

    /// Providers the server (or the saved settings) reports as configured.
    fn configured_list(self) -> Value {
        let server = self
            .server
            .data
            .with(|data| data["configuredAiProviders"].clone());
        if server.is_array() {
            server
        } else {
            self.draft
                .with(|d| d.baseline()["configuredAiProviders"].clone())
        }
    }

    fn key_status(self, provider: &str) -> KeyStatus {
        let Some(field) = key_field(provider) else {
            return KeyStatus::NotConfigured;
        };
        let entry = self.entry(provider);
        let configured = self.configured_list();
        self.server.data.with(|server| {
            self.draft.with(|d| {
                let current = d.value().unwrap_or(Value::Null);
                let environment = environment_supplied(
                    provider,
                    entry["source"].as_str(),
                    &configured,
                    &text(d.baseline(), "anthropicEndpoint"),
                );
                key_status(d.baseline(), &current, server, field, environment)
            })
        })
    }

    /// `(translation key, badge tone)` for the provider's current state.
    fn badge(self, provider: &str) -> (&'static str, &'static str) {
        let value = draft_value(self.draft);
        match provider_info(provider).map(|info| info.kind) {
            Some(ProviderKind::Cli) => {
                let Some(field) = cli_enabled_field(provider) else {
                    return ("FlowAISettings.statusUnknown", "");
                };
                let enabled = value[field].as_bool().unwrap_or(false);
                let saved = self
                    .draft
                    .with(|d| d.baseline()[field].as_bool().unwrap_or(false));
                if enabled != saved {
                    return ("FlowAISettings.statusUnsaved", "warning");
                }
                cli_badge(enabled, &self.entry(provider), self.status.loading.get())
            }
            Some(ProviderKind::Local) => {
                let field = match provider {
                    PROVIDER_OLLAMA => "ollamaEndpoint",
                    PROVIDER_LM_STUDIO => "lmStudioEndpoint",
                    _ => "anthropicEndpoint",
                };
                let mut endpoint = text(&value, field).trim().to_string();
                let dirty = self.draft.with(|d| text(d.baseline(), field)) != text(&value, field);
                // The shared endpoint left at Anthropic's own address is the
                // cloud provider, not a local runtime.
                let cloud = provider == PROVIDER_ANTHROPIC_LOCAL
                    && endpoint.trim_end_matches('/') == DEFAULT_ANTHROPIC_ENDPOINT;
                if cloud {
                    endpoint.clear();
                }
                let configured = self
                    .configured_list()
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == provider));
                local_badge(&endpoint, dirty, configured, &self.entry(provider))
            }
            _ => self.key_status(provider).badge(),
        }
    }

    /// Whether a provider is offered as the default assistant.
    fn available(self, provider: &str) -> bool {
        match provider_info(provider).map(|info| info.kind) {
            Some(ProviderKind::Cli) => cli_enabled_field(provider)
                .is_some_and(|field| draft_value(self.draft)[field] == true),
            Some(ProviderKind::Local) => {
                matches!(
                    self.badge(provider).0,
                    "FlowAISettings.statusReachable"
                        | "FlowAISettings.statusConfigured"
                        | "FlowAISettings.statusUnsaved"
                ) || text(&draft_value(self.draft), "localProvider") == provider
            }
            _ => self.key_status(provider).usable(),
        }
    }

    /// Run one real turn against a provider with the values on the page.
    fn test(self, provider: &'static str) {
        let context = self.context;
        if self.testing.get_untracked().is_some()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        let value = self
            .draft
            .with_untracked(|d| d.value().unwrap_or(Value::Null));
        let payload = build_test_ai_payload(provider, &value);
        self.test_ticket
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = self.test_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Settings,
            true,
            true,
            self.test_ticket,
            ticket,
        );
        self.results.update(|results| {
            results.remove(provider);
        });
        self.testing.set(Some(provider));
        let mut busy_guard = crate::tabs::busy::ValueBusyGuard::for_generation(
            self.testing,
            self.test_ticket,
            ticket,
        );
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/settings/test-ai", Some(&payload))
                .await;
            if self.testing.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            self.results.update(|results| {
                results.insert(
                    provider,
                    TestOutcome {
                        payload,
                        error: result.err(),
                    },
                );
            });
        });
    }
}

/// Expand, scroll to and focus a provider's row once it is in the document.
fn focus_provider_row(provider: &'static str, attempts: u8) {
    request_animation_frame(move || {
        let Some(document) = web_sys::window().and_then(|window| window.document()) else {
            return;
        };
        let element = |id: &str| {
            document
                .get_element_by_id(id)
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        };
        let field = crate::tabs::ai_chat::PROVIDERS
            .iter()
            .find(|(id, _, _)| *id == provider)
            .and_then(|(_, _, field)| element(field));
        let row = element(row_id(provider));
        if let Some(field) = &field {
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Center);
            field.scroll_into_view_with_scroll_into_view_options(&options);
            let _ = field.focus();
            let focused = document
                .active_element()
                .is_some_and(|active| active.id() == field.id());
            if focused {
                return;
            }
        }
        if attempts > 0 {
            focus_provider_row(provider, attempts - 1);
        } else if let Some(row) = row {
            // The field can't take focus (read-only access); land on its row.
            row.scroll_into_view();
            let _ = row.focus();
        }
    });
}

#[component]
pub(super) fn ProviderSettings(
    draft: JsonDraft,
    busy: RwSignal<bool>,
    on_save: Callback<()>,
    focus_provider: RwSignal<Option<&'static str>>,
) -> impl IntoView {
    let context = app();
    let admin = Memo::new(move |_| context.is_admin());
    view! {
        {move || {
            if admin.get() {
                view! { <AdminProviders draft busy on_save focus_provider /> }.into_any()
            } else {
                view! { <MemberSummary draft /> }.into_any()
            }
        }}
    }
}

#[component]
fn AdminProviders(
    draft: JsonDraft,
    busy: RwSignal<bool>,
    on_save: Callback<()>,
    focus_provider: RwSignal<Option<&'static str>>,
) -> impl IntoView {
    let context = app();
    let can_read = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let panel = Panel {
        context,
        draft,
        status: use_api_when(can_read, Signal::derive(|| STATUS_PATH.to_string())),
        catalog: use_api_when(
            can_read,
            Signal::derive(|| "/api/v1/auth/ai/catalog".to_string()),
        ),
        server: use_api_when(
            can_read,
            Signal::derive(|| "/api/v1/auth/settings".to_string()),
        ),
        expanded: RwSignal::new(BTreeSet::new()),
        testing: RwSignal::new(None),
        results: RwSignal::new(BTreeMap::new()),
        test_ticket: RwSignal::new(0),
    };
    Effect::new(move |_| {
        let Some(id) = focus_provider.get() else {
            return;
        };
        focus_provider.set(None);
        if let Some(info) = provider_info(id) {
            panel.expanded.update(|set| {
                set.insert(info.id);
            });
            focus_provider_row(info.id, 30);
        }
    });
    // A server, session or grant change makes results and in-flight tests void.
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        context.can_write_area(PeerArea::Settings);
        panel
            .test_ticket
            .update(|ticket| *ticket = ticket.wrapping_add(1));
        panel.testing.set(None);
        panel.results.set(BTreeMap::new());
    });
    // Ask the server again after a save, or when saved settings change elsewhere.
    let refresh = move || {
        panel.status.refresh();
        panel.catalog.refresh();
        panel.server.refresh();
    };
    let saved = Memo::new(move |_| {
        draft.with(|d| {
            AI_FIELDS
                .iter()
                .map(|field| d.baseline()[*field].clone())
                .collect::<Vec<_>>()
        })
    });
    Effect::new(move |previous: Option<()>| {
        saved.track();
        if previous.is_some() {
            refresh();
        }
    });
    // Replacing a key leaves the masked baseline unchanged, so watch the save too.
    Effect::new(move |was_busy: Option<bool>| {
        let saving = busy.get();
        if was_busy == Some(true) && !saving {
            refresh();
        }
        saving
    });
    let rechecking = RwSignal::new(false);
    let recheck = move || {
        if rechecking.get_untracked() {
            return;
        }
        let session = context.session_epoch.get_untracked();
        let server = context.server_epoch.get_untracked();
        rechecking.set(true);
        spawn_local(async move {
            let result = ApiClient.get(&format!("{STATUS_PATH}?refresh=1")).await;
            if rechecking.try_get_untracked().is_none() {
                return;
            }
            rechecking.set(false);
            if context.session_epoch.try_get_untracked() != Some(session)
                || context.server_epoch.try_get_untracked() != Some(server)
            {
                return;
            }
            match result {
                Ok(status) => {
                    panel.status.commit(status);
                    panel.catalog.refresh();
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let can_write = Signal::derive(move || context.can_write_area(PeerArea::Settings));
    let mismatch = Memo::new(move |_| {
        draft.with(|d| blocks_save(&d.value().unwrap_or(Value::Null), d.dirty_fields()))
    });
    let rebind = Memo::new(move |_| {
        draft.with(|d| anthropic_rebind_required(d.baseline(), &d.value().unwrap_or(Value::Null)))
    });
    let blocked = Signal::derive(move || !can_write.get() || mismatch.get() || rebind.get());
    let blocked_reason = Signal::derive(move || {
        if let Some(reason) = context.area_block_reason(PeerArea::Settings, true) {
            reason
        } else if mismatch.get() {
            tt(context, "FlowAISettings.fixModel")
        } else if rebind.get() {
            tt(context, "FlowAISettings.endpointGuardRequired")
        } else {
            String::new()
        }
    });
    let rows = move |kind: ProviderKind| {
        PROVIDER_INFO
            .iter()
            .filter(|info| info.kind == kind)
            .map(|info| view! { <ProviderRow panel provider=info.id /> })
            .collect_view()
    };
    view! {
        <Show when=move || !can_write.get()>
            <p class="af-notice af-notice-warn">
                {move || context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()}
            </p>
        </Show>
        <fieldset class="min-w-0 space-y-6" disabled=move || !can_write.get()>
            <DefaultAssistant panel />
            <Section>
                <div class="af-section-head">
                    <h2>{move || tt(context, kind_label_key(ProviderKind::Cli))}</h2>
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-btn"
                            data-tone="accent"
                            disabled=move || rechecking.get()
                            on:click=move |_| recheck()
                        >
                            {move || tt(
                                context,
                                if rechecking.get() {
                                    "FlowAISettings.statusChecking"
                                } else {
                                    "FlowAISettings.recheck"
                                },
                            )}
                        </button>
                    </div>
                </div>
                <p class="text-xs text-[var(--af-fg-muted)] py-2">
                    {move || {
                        let run_as = panel.status.data.with(|status| status["runAs"].clone());
                        let (user, home) = (text(&run_as, "user"), text(&run_as, "home"));
                        let intro = tt(context, "FlowAISettings.cliIntro");
                        if user.is_empty() || home.is_empty() {
                            intro
                        } else {
                            format!(
                                "{intro} {}",
                                tt_with(
                                    context,
                                    "FlowAISettings.runAs",
                                    &[("user", &user), ("home", &home)],
                                ),
                            )
                        }
                    }}
                </p>
                <Show when=move || panel.status.error.with(Option::is_some)
                    && panel.status.data.with(Value::is_null)>
                    <p role="status" class="af-notice af-notice-info text-sm">
                        {move || tt(context, "FlowAISettings.statusUnavailable")}
                    </p>
                </Show>
                <div class="af-provider-list">{rows(ProviderKind::Cli)}</div>
            </Section>
            <Section title=Signal::derive(move || tt(context, kind_label_key(ProviderKind::Cloud)))>
                <p class="text-xs text-[var(--af-fg-muted)] py-2">
                    {move || tt(context, "FlowAISettings.testHint")}
                </p>
                <div class="af-provider-list">{rows(ProviderKind::Cloud)}</div>
            </Section>
            <Section title=Signal::derive(move || tt(context, kind_label_key(ProviderKind::Local)))>
                <div class="af-provider-list">{rows(ProviderKind::Local)}</div>
            </Section>
            <Show when=move || rebind.get()>
                <p role="alert" class="af-notice af-notice-danger text-sm">
                    {move || tt(context, "FlowAISettings.endpointGuardRequired")}
                </p>
            </Show>
            <DraftButtons
                draft
                busy
                on_save
                label="Settings.saveConfig"
                saving_label="Settings.saving"
                disabled=blocked
                title=blocked_reason
            />
        </fieldset>
    }
}
