//! Settings → FlowAI: the default assistant, and one row per provider.
use super::*;
use crate::state::use_api_typed_when;
use crate::tabs::ai_chat::catalog::{kind_label_key, provider_label, Catalog};
use crate::tabs::ai_chat::errors;
use crate::tabs::l10n::{fmt_or_dash, fmt_time, ActionMenu};
use crate::tabs::typed_feedback::{is_decode_error, DecodeFeedback};
use af_models::ai_models::{
    cloud_provider_for_model, model_matches_provider, provider_info, AiCatalog, AiProviderSource,
    AiProviderStatus, AiProvidersStatus, CliAuthState, CliProviderStatus, CliSandboxState,
    CliSignInMethod, LocalProviderStatus, ProviderKind, TestAiConnectionRequest,
    TestAiConnectionResponse, PROVIDERS as PROVIDER_INFO, PROVIDER_ANTHROPIC,
    PROVIDER_ANTHROPIC_LOCAL, PROVIDER_CLAUDE_CLI, PROVIDER_CODEX_CLI, PROVIDER_GEMINI,
    PROVIDER_GEMINI_ACP, PROVIDER_LM_STUDIO, PROVIDER_OLLAMA, PROVIDER_OPENAI,
};
use af_web_core::api::{json_body, ApiError};
use af_web_ui::{Icon, IconName};
use std::collections::{BTreeMap, BTreeSet};

mod default_assistant;
use default_assistant::*;
pub(super) use default_assistant::{blocks_save, edited_model_is_invalid};
mod keys;
pub(super) use keys::anthropic_rebind_required;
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
    request: TestAiConnectionRequest,
    error: Option<ApiError>,
}

/// Everything the provider rows share. Reading methods subscribe to the draft
/// and server resources.
#[derive(Clone, Copy)]
struct Panel {
    /// Captured at mount: click handlers have no reactive owner to look it up in.
    context: crate::state::AppContext,
    draft: JsonDraft,
    status: ApiResource<Option<AiProvidersStatus>>,
    catalog: ApiResource<Option<AiCatalog>>,
    /// The unmodified settings payload: key mask suffixes and the capability list.
    server: ApiResource,
    expanded: RwSignal<BTreeSet<&'static str>>,
    testing: RwSignal<Option<&'static str>>,
    results: RwSignal<BTreeMap<&'static str, TestOutcome>>,
    test_ticket: RwSignal<u64>,
}

impl Panel {
    fn cli_entry(self, provider: &str) -> Option<CliProviderStatus> {
        self.status
            .data
            .with(|status| match status_entry(status.as_ref(), provider)? {
                AiProviderStatus::Cli(entry) => Some(entry.clone()),
                _ => None,
            })
    }

    fn local_entry(self, provider: &str) -> Option<LocalProviderStatus> {
        self.status
            .data
            .with(|status| match status_entry(status.as_ref(), provider)? {
                AiProviderStatus::Local(entry) => Some(entry.clone()),
                _ => None,
            })
    }

    /// Where the server found a cloud key. `Unknown` when it did not say.
    fn key_source(self, provider: &str) -> AiProviderSource {
        self.status
            .data
            .with(|status| match status_entry(status.as_ref(), provider) {
                Some(AiProviderStatus::Cloud(entry)) => entry.source,
                _ => AiProviderSource::Unknown,
            })
    }

    fn catalog(self) -> Catalog {
        self.catalog
            .data
            .with(|catalog| catalog.as_ref().map(Catalog::from_api))
            .unwrap_or_else(|| Catalog::fallback(&draft_value(self.draft), true))
    }

    fn catalog_untracked(self) -> Catalog {
        self.catalog
            .data
            .with_untracked(|catalog| catalog.as_ref().map(Catalog::from_api))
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
        let source = self.key_source(provider);
        let configured = self.configured_list();
        self.server.data.with(|server| {
            self.draft.with(|d| {
                let current = d.value().unwrap_or(Value::Null);
                let environment = environment_supplied(
                    provider,
                    source,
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
                cli_badge(
                    enabled,
                    self.cli_entry(provider).as_ref(),
                    self.status.loading.get(),
                )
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
                local_badge(
                    &endpoint,
                    dirty,
                    configured,
                    self.local_entry(provider).as_ref(),
                )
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
        let request = build_test_ai_request(provider, &value);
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
                .post_typed::<TestAiConnectionResponse>(
                    "/api/v1/admin/settings/test-ai",
                    Some(&json_body(&request)),
                )
                .await;
            if self.testing.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            self.results.update(|results| {
                results.insert(
                    provider,
                    TestOutcome {
                        request,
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

/// Splits a translated `FlowAISettings.runAs` template around `{user}` and
/// `{home}` into `(text, is_mono)` segments, preserving every locale's word order.
fn split_run_as(template: &str, user: &str, home: &str) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let mut rest = template;
    while !rest.is_empty() {
        let next_user = rest.find("{user}").map(|idx| (idx, "{user}", user));
        let next_home = rest.find("{home}").map(|idx| (idx, "{home}", home));
        let chosen = match (next_user, next_home) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some((idx, token, value)) = chosen else {
            segments.push((rest.to_string(), false));
            break;
        };
        if idx > 0 {
            segments.push((rest[..idx].to_string(), false));
        }
        segments.push((value.to_string(), true));
        rest = &rest[idx + token.len()..];
    }
    segments
}

/// Moves the punctuation that directly follows a monospace value (the full stop
/// after the home path) onto that segment, so it never wraps to a line of its own.
/// Returns `(text, is_mono, tail)`; text and tails still join to the sentence.
fn attach_tails(segments: Vec<(String, bool)>) -> Vec<(String, bool, String)> {
    let mut joined: Vec<(String, bool, String)> = Vec::new();
    for (mut part, is_mono) in segments {
        if let Some((_, true, tail)) = joined.last_mut() {
            if !is_mono {
                let end = part
                    .find(|c: char| c.is_whitespace() || c.is_alphanumeric())
                    .unwrap_or(part.len());
                *tail = part.drain(..end).collect();
            }
        }
        if !part.is_empty() {
            joined.push((part, is_mono, String::new()));
        }
    }
    joined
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
        status: use_api_typed_when(can_read, Signal::derive(|| STATUS_PATH.to_string())),
        catalog: use_api_typed_when(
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
            let result = ApiClient
                .get_typed::<AiProvidersStatus>(&format!("{STATUS_PATH}?refresh=1"))
                .await;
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
                    panel.status.commit(Some(status));
                    panel.catalog.refresh();
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    };
    let can_write = Signal::derive(move || context.can_write_area(PeerArea::Settings));
    let rebind = Memo::new(move |_| {
        draft.with(|d| anthropic_rebind_required(d.baseline(), &d.value().unwrap_or(Value::Null)))
    });
    let block = Memo::new(move |_| draft.with(draft_block));
    let blocked = Signal::derive(move || !can_write.get() || block.get().is_some());
    let blocked_reason = Signal::derive(move || save_title(context, block.get()));
    let rows = move |kind: ProviderKind| {
        PROVIDER_INFO
            .iter()
            .filter(|info| info.kind == kind)
            .map(|info| view! { <ProviderRow panel provider=info.id /> })
            .collect_view()
    };
    // The run-as user and home are shown in monospace.
    let cli_description = ViewFn::from(move || {
        view! {
            {move || {
                let (user, home) = panel.status.data.with(|status| {
                    status
                        .as_ref()
                        .map(|status| (status.run_as.user.clone(), status.run_as.home.clone()))
                        .unwrap_or_default()
                });
                let intro = tt(context, "FlowAISettings.cliIntro");
                if user.is_empty() || home.is_empty() {
                    view! { <span>{intro}</span> }.into_any()
                } else {
                    let template = tt(context, "FlowAISettings.runAs");
                    let segments = attach_tails(split_run_as(&template, &user, &home));
                    view! {
                        <span>
                            {intro}
                            " "
                            {segments
                                .into_iter()
                                .map(|(part, is_mono, tail)| {
                                    if !is_mono {
                                        return view! { <span>{part}</span> }.into_any();
                                    }
                                    let value = view! {
                                        <code class="af-set-prov-mono af-set-wrap">
                                            {wrapped_value(&part)}
                                        </code>
                                    };
                                    if tail.is_empty() {
                                        value.into_any()
                                    } else {
                                        view! {
                                            <span class="af-set-prov-tail">{value}{tail}</span>
                                        }
                                            .into_any()
                                    }
                                })
                                .collect_view()}
                        </span>
                    }
                    .into_any()
                }
            }}
        }
    });
    let recheck_tool = ViewFn::from(move || {
        view! {
            <button
                type="button"
                class="af-btn af-v2-btn--sm"
                disabled=move || rechecking.get()
                on:click=move |_| recheck()
            >
                <Icon name=IconName::RefreshCw />
                <span>
                    {move || tt(
                        context,
                        if rechecking.get() {
                            "FlowAISettings.statusChecking"
                        } else {
                            "FlowAISettings.recheck"
                        },
                    )}
                </span>
            </button>
        }
    });
    view! {
        <Show when=move || !can_write.get()>
            <div class="af-notice af-notice-warn af-v2-callout" data-tone="warn">
                <Icon name=IconName::CircleAlert />
                <span>
                    {move || context.area_block_reason(PeerArea::Settings, true).unwrap_or_default()}
                </span>
            </div>
        </Show>
        <fieldset class="af-set-prov-stack min-w-0" disabled=move || !can_write.get()>
            <DecodeFeedback resource=panel.catalog />
            <DefaultAssistant panel busy on_save blocked blocked_reason rebind />
            <SettingsGroup
                title=kind_label_key(ProviderKind::Cli)
                description_view=cli_description
                tools=recheck_tool
                panel=false
            >
                <DecodeFeedback resource=panel.status />
                <Show when=move || panel.status.data.with(Option::is_none)
                    && panel.status.error.with(|error| {
                        error.as_ref().is_some_and(|error| !is_decode_error(error))
                    })>
                    <div role="status" class="af-notice af-notice-info af-v2-callout" data-tone="accent">
                        <Icon name=IconName::Info />
                        <span>{move || tt(context, "FlowAISettings.statusUnavailable")}</span>
                    </div>
                </Show>
                <div class="af-provider-list af-v2-panel af-set-list">{rows(ProviderKind::Cli)}</div>
            </SettingsGroup>
            <Section
                title=Signal::derive(move || tt(context, kind_label_key(ProviderKind::Cloud)))
                heading_level=4
            >
                <div class="af-provider-list af-v2-panel af-set-list">{rows(ProviderKind::Cloud)}</div>
            </Section>
            <Section
                title=Signal::derive(move || tt(context, kind_label_key(ProviderKind::Local)))
                heading_level=4
            >
                <div class="af-provider-list af-v2-panel af-set-list">{rows(ProviderKind::Local)}</div>
                <p class="af-set-note">
                    <Icon name=IconName::Info />
                    <span>{move || tt(context, "FlowAISettings.testHint")}</span>
                </p>
            </Section>
        </fieldset>
    }
}
