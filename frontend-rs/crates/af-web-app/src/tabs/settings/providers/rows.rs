//! One provider row: status, "Test", the actions menu and the expandable fields.
use super::*;
use af_web_ui::{Icon, IconName};

/// Neutral 32px mark rendered at the start of a provider row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProviderMark {
    Letter(&'static str),
    Icon(IconName),
}

/// Neutral letter or stroke-icon mark for each known provider.
pub(super) fn provider_mark(provider: &str) -> ProviderMark {
    match provider {
        PROVIDER_CLAUDE_CLI => ProviderMark::Letter("C"),
        PROVIDER_CODEX_CLI => ProviderMark::Letter("X"),
        PROVIDER_GEMINI_ACP | PROVIDER_GEMINI => ProviderMark::Letter("G"),
        PROVIDER_OPENAI => ProviderMark::Letter("O"),
        PROVIDER_ANTHROPIC => ProviderMark::Letter("A"),
        PROVIDER_OLLAMA | PROVIDER_LM_STUDIO | PROVIDER_ANTHROPIC_LOCAL => {
            ProviderMark::Icon(IconName::HardDrive)
        }
        _ => ProviderMark::Icon(IconName::Sparkles),
    }
}

#[component]
pub(super) fn ProviderMarkBadge(provider: &'static str) -> impl IntoView {
    view! {
        <span class="af-set-item-mark" aria-hidden="true">
            {match provider_mark(provider) {
                ProviderMark::Letter(letter) => view! { <span>{letter}</span> }.into_any(),
                ProviderMark::Icon(icon) => view! { <Icon name=icon /> }.into_any(),
            }}
        </span>
    }
}

#[component]
pub(super) fn ProviderChip(
    #[prop(into)] label: Signal<String>,
    #[prop(into)] tone: Signal<Option<&'static str>>,
    #[prop(into)] dot: Signal<bool>,
) -> impl IntoView {
    view! {
        <span class="af-v2-chip af-v2-chip--sm af-set-prov-chip" data-tone=move || tone.get()>
            <Show when=move || dot.get()>
                <span class="af-v2-dot" aria-hidden="true"></span>
            </Show>
            {move || label.get()}
        </span>
    }
}

/// The DOM id of a provider's row, used by `providers/<id>` deep links.
pub(super) fn row_id(provider: &str) -> &'static str {
    match provider {
        PROVIDER_GEMINI => "flowai-provider-gemini",
        PROVIDER_OPENAI => "flowai-provider-openai",
        PROVIDER_ANTHROPIC => "flowai-provider-anthropic",
        PROVIDER_OLLAMA => "flowai-provider-ollama",
        PROVIDER_LM_STUDIO => "flowai-provider-lm-studio",
        PROVIDER_ANTHROPIC_LOCAL => "flowai-provider-anthropic-local",
        PROVIDER_CLAUDE_CLI => "flowai-provider-claude-cli",
        PROVIDER_CODEX_CLI => "flowai-provider-codex-cli",
        PROVIDER_GEMINI_ACP => "flowai-provider-gemini-acp",
        _ => "flowai-provider",
    }
}

fn copy_to_clipboard(context: crate::state::AppContext, value: String) {
    spawn_local(async move {
        let copied = match web_sys::window() {
            Some(window) => JsFuture::from(window.navigator().clipboard().write_text(&value))
                .await
                .is_ok(),
            None => false,
        };
        context.toast(
            tt(
                context,
                if copied {
                    "SettingsUi.copied"
                } else {
                    "SettingsUi.copyFailed"
                },
            ),
            !copied,
        );
    });
}

/// `(sub-line text, use monospace)` for one provider row.
fn row_hint(panel: Panel, provider: &'static str) -> (String, bool) {
    let context = panel.context;
    let value = draft_value(panel.draft);
    match provider_info(provider).map(|info| info.kind) {
        Some(ProviderKind::Cloud) => (tt(context, "FlowAISettings.authApiKey"), false),
        Some(ProviderKind::Local) => {
            let endpoint = match provider {
                PROVIDER_OLLAMA => text(&value, "ollamaEndpoint"),
                PROVIDER_LM_STUDIO => text(&value, "lmStudioEndpoint"),
                _ => text(&value, "anthropicEndpoint"),
            };
            if endpoint.trim().is_empty() {
                (tt(context, "FlowAISettings.defaultEndpoint"), false)
            } else {
                (endpoint, true)
            }
        }
        _ => {
            if panel.badge(provider).0 == "FlowAISettings.statusOff" {
                return (tt(context, "FlowAISettings.cliOffHint"), false);
            }
            let entry = panel.entry(provider);
            let mut facts = Vec::new();
            if entry["installed"] == true {
                facts.push(tt(context, "FlowAISettings.installed"));
                facts.push(text(&entry, "version"));
                facts.push(tt(context, sign_in_key(&entry)));
            }
            facts.retain(|fact| !fact.is_empty());
            if facts.is_empty() {
                (tt(context, "FlowAISettings.cliHint"), false)
            } else {
                (facts.join(" · "), false)
            }
        }
    }
}

#[component]
pub(super) fn ProviderRow(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    let kind = provider_info(provider).map_or(ProviderKind::Cloud, |info| info.kind);
    let name = Signal::derive(move || provider_label(context, provider));
    let open = Memo::new(move |_| panel.expanded.with(|set| set.contains(provider)));
    let hint = Memo::new(move |_| row_hint(panel, provider));
    let badge = Memo::new(move |_| panel.badge(provider));
    let chip_label = Signal::derive(move || {
        if kind == ProviderKind::Cloud {
            panel.key_status(provider).describe(context)
        } else {
            tt(context, badge.get().0)
        }
    });
    let chip_tone = Signal::derive(move || {
        if kind == ProviderKind::Cloud {
            panel.key_status(provider).chip_tone()
        } else {
            let (label_key, legacy_tone) = badge.get();
            v2_chip_tone(label_key, legacy_tone)
        }
    });
    let chip_dot = Signal::derive(move || {
        if kind == ProviderKind::Cloud {
            false
        } else {
            chip_has_dot(badge.get().0)
        }
    });
    let login = Signal::derive(move || text(&panel.entry(provider), "loginCommand"));
    let testing = Memo::new(move |_| panel.testing.get() == Some(provider));
    let toggle = move |_| {
        panel.expanded.update(|set| {
            if !set.remove(provider) {
                set.insert(provider);
            }
        });
    };
    view! {
        <div
            class="af-provider af-set-item min-w-0"
            id=row_id(provider)
            data-testid=format!("provider-row-{provider}")
            tabindex="-1"
        >
            <ProviderMarkBadge provider />
            <div class="af-set-item-body min-w-0">
                <div class="af-set-item-name">
                    <span class="af-item-title">{move || name.get()}</span>
                    <ProviderChip label=chip_label tone=chip_tone dot=chip_dot />
                </div>
                <p class=move || {
                    if hint.get().1 {
                        "af-set-item-sub af-set-prov-mono af-set-wrap"
                    } else {
                        "af-set-item-sub break-words"
                    }
                }>
                    {move || {
                        let (text, mono) = hint.get();
                        if mono {
                            wrapped_value(&text).into_any()
                        } else {
                            text.into_any()
                        }
                    }}
                </p>
            </div>
            <div class="af-actions af-set-item-actions">
                <button
                    type="button"
                    class="af-btn af-v2-btn--sm"
                    aria-label=move || tt_with(
                        context,
                        "FlowAISettings.testProvider",
                        &[("provider", &name.get())],
                    )
                    disabled=move || {
                        panel.testing.get().is_some()
                            || !context.can_write_area(PeerArea::Settings)
                    }
                    title=move || context.area_block_reason(PeerArea::Settings, true)
                    on:click=move |_| panel.test(provider)
                >
                    {move || tt(
                        context,
                        if testing.get() {
                            "FlowAISettings.testing"
                        } else {
                            "FlowAISettings.test"
                        },
                    )}
                </button>
                {cli_enabled_field(provider).map(|field| {
                    let label_id = next_setting_id("setting-title");
                    let checked = Signal::derive(move || {
                        draft_value(panel.draft)[field].as_bool().unwrap_or(false)
                    });
                    let on_toggle = Callback::new(move |value: bool| {
                        edit(panel.draft, field, json!(value));
                    });
                    view! {
                        <span class="sr-only" id=label_id.clone()>
                            {move || tt_with(
                                context,
                                "FlowAISettings.enableProvider",
                                &[("provider", &name.get())],
                            )}
                        </span>
                        <SettingSwitch
                            checked
                            on_toggle
                            labelledby=label_id
                            id=field
                        />
                    }
                })}
                <ActionMenu label=Signal::derive(move || {
                    tt_with(context, "More actions for {name}", &[("name", &name.get())])
                })>
                    <button
                        type="button"
                        class="af-btn"
                        aria-expanded=move || open.get().to_string()
                        on:click=toggle
                    >
                        {move || tt(
                            context,
                            if open.get() {
                                "FlowAISettings.hideSettings"
                            } else {
                                "FlowAISettings.editSettings"
                            },
                        )}
                    </button>
                    {(kind == ProviderKind::Cli).then(|| view! {
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || login.with(String::is_empty)
                            on:click=move |_| copy_to_clipboard(context, login.get_untracked())
                        >
                            {move || tt(context, "FlowAISettings.copyLogin")}
                        </button>
                    })}
                    {key_field(provider).map(|field| view! { <KeyMenuItem panel provider field /> })}
                </ActionMenu>
            </div>
            <TestResult panel provider />
            <Show when=move || open.get()>
                <div class="af-subsection af-provider-panel af-set-item-extra min-w-0">
                    {match kind {
                        ProviderKind::Cloud => view! { <CloudFields panel provider /> }.into_any(),
                        ProviderKind::Local => view! { <LocalFields panel provider /> }.into_any(),
                        ProviderKind::Cli => view! { <CliFields panel provider /> }.into_any(),
                    }}
                </div>
            </Show>
        </div>
    }
}

/// "Clear saved key", or "Keep saved key" while a clear is pending.
#[component]
fn KeyMenuItem(panel: Panel, provider: &'static str, field: &'static str) -> impl IntoView {
    let context = app();
    let clearing = Memo::new(move |_| panel.key_status(provider) == KeyStatus::ClearOnSave);
    let stored = Memo::new(move |_| panel.draft.with(|d| !text(d.baseline(), field).is_empty()));
    view! {
        <button
            type="button"
            class="af-btn"
            data-tone=move || (!clearing.get()).then_some("danger")
            disabled=move || !stored.get()
            on:click=move |_| {
                let next = if clearing.get_untracked() {
                    panel.draft.with_untracked(|d| text(d.baseline(), field))
                } else {
                    String::new()
                };
                edit(panel.draft, field, json!(next));
            }
        >
            {move || tt(
                context,
                if clearing.get() { "Keep saved key" } else { "Clear saved key" },
            )}
        </button>
    }
}

#[component]
fn TestResult(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    // A result only describes the values it was run with.
    let outcome = Signal::derive(move || {
        let current = build_test_ai_payload(provider, &draft_value(panel.draft));
        panel.results.with(|results| {
            results
                .get(provider)
                .filter(|outcome| outcome.payload == current)
                .cloned()
        })
    });
    view! {
        {move || {
            outcome
                .get()
                .map(|outcome| match outcome.error {
                    None => view! {
                        <p
                            role="status"
                            class="af-notice af-notice-ok af-v2-callout af-set-item-extra"
                            data-tone="ok"
                        >
                            <Icon name=IconName::Check />
                            <span>
                                {move || tt_with(
                                    context,
                                    "FlowAISettings.testSucceeded",
                                    &[("provider", &provider_label(context, provider))],
                                )}
                            </span>
                        </p>
                    }
                    .into_any(),
                    Some(error) => {
                        let detail = errors::detail(&error);
                        let code = error.code.clone();
                        view! {
                            <div
                                role="alert"
                                class="af-notice af-notice-danger af-v2-callout af-set-item-extra"
                                data-tone="bad"
                            >
                                <Icon name=IconName::CircleAlert />
                                <div class="af-set-prov-alert-body min-w-0">
                                    <p>{move || errors::user_message(context, &error, provider)}</p>
                                    {code.map(|code| {
                                        view! { <p class="af-set-prov-mono af-set-wrap">{wrapped_value(&code)}</p> }
                                    })}
                                    {detail.map(|detail| view! {
                                        <pre class="af-code af-v2-code whitespace-pre-wrap break-words">{detail}</pre>
                                    })}
                                </div>
                            </div>
                        }
                        .into_any()
                    }
                })
        }}
    }
}

#[component]
fn CloudFields(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    let field = key_field(provider).unwrap_or("geminiApiKey");
    let label = match provider {
        PROVIDER_OPENAI => "OpenAI API key",
        PROVIDER_ANTHROPIC => "Claude API key",
        _ => "Gemini API key",
    };
    let visible = RwSignal::new(false);
    let status = Memo::new(move |_| panel.key_status(provider));
    let stored = Memo::new(move |_| draft.with(|d| !text(d.baseline(), field).is_empty()));
    view! {
        <div class="af-set-prov-kv min-w-0">
            <label for=field class="af-set-prov-label">
                {move || tt(context, label)}
            </label>
            <div class="af-set-prov-field min-w-0">
                <div class="af-set-copy">
                    <input
                        id=field
                        type=move || if visible.get() { "text" } else { "password" }
                        autocomplete="new-password"
                        class="af-input af-v2-input af-v2-input--mono w-full min-w-0"
                        placeholder=move || tt(
                            context,
                            if stored.get() {
                                "Leave unchanged to keep the stored key"
                            } else {
                                "FlowAISettings.keyPlaceholder"
                            },
                        )
                        prop:value=move || {
                            let value = text(&draft_value(draft), field);
                            if is_masked_or_encrypted_key(&value) { String::new() } else { value }
                        }
                        on:input=move |event| {
                            let typed = event_target_value(&event);
                            // Emptying the box keeps the stored key; clearing it is
                            // an explicit action in the row's menu.
                            let next = if typed.is_empty() {
                                draft.with_untracked(|d| text(d.baseline(), field))
                            } else {
                                typed
                            };
                            edit(draft, field, json!(next));
                        }
                    />
                    <button
                        type="button"
                        class="af-v2-icon-btn"
                        aria-label=move || tt(context, "Show entered key")
                        title=move || tt(context, "Show entered key")
                        aria-pressed=move || visible.get().to_string()
                        on:click=move |_| visible.update(|v| *v = !*v)
                    >
                        {move || {
                            if visible.get() {
                                view! { <Icon name=IconName::EyeOff /> }.into_any()
                            } else {
                                view! { <Icon name=IconName::Eye /> }.into_any()
                            }
                        }}
                    </button>
                </div>
                <p
                    data-testid=format!("key-status-{provider}")
                    class=move || {
                        if matches!(status.get(), KeyStatus::ClearOnSave | KeyStatus::NewUnsaved) {
                            "af-set-prov-note af-set-prov-note--warn"
                        } else {
                            "af-set-prov-note"
                        }
                    }
                >
                    {move || status.get().describe(context)}
                </p>
                <Show when=move || status.get() == KeyStatus::ClearOnSave>
                    <p class="af-set-prov-note">
                        {move || tt(context, "FlowAISettings.testUsesSavedKey")}
                    </p>
                </Show>
            </div>
            {(provider == PROVIDER_ANTHROPIC).then(|| view! {
                <label for="anthropicCloudEndpoint" class="af-set-prov-label">
                    {move || tt(context, "Claude / Anthropic endpoint")}
                </label>
                <input
                    id="anthropicCloudEndpoint"
                    type="url"
                    autocomplete="off"
                    class="af-input af-v2-input af-v2-input--mono w-full min-w-0"
                    placeholder=DEFAULT_ANTHROPIC_ENDPOINT
                    prop:value=move || text(&draft_value(draft), "anthropicEndpoint")
                    on:input=move |event| {
                        edit(draft, "anthropicEndpoint", json!(event_target_value(&event)))
                    }
                />
            })}
        </div>
        {(provider == PROVIDER_ANTHROPIC).then(|| view! {
            <EndpointGuard panel />
        })}
    }
}

/// Explains the shared Anthropic endpoint whenever a cloud key is stored.
#[component]
fn EndpointGuard(panel: Panel) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    let stored =
        Memo::new(move |_| draft.with(|d| !text(d.baseline(), "anthropicApiKey").is_empty()));
    let required = Memo::new(move |_| {
        draft.with(|d| anthropic_rebind_required(d.baseline(), &d.value().unwrap_or(Value::Null)))
    });
    view! {
        <Show when=move || stored.get()>
            <div
                role="note"
                data-testid="anthropic-endpoint-guard"
                class=move || {
                    if required.get() {
                        "af-notice af-notice-warn af-v2-callout"
                    } else {
                        "af-notice af-notice-info af-v2-callout"
                    }
                }
                data-tone=move || if required.get() { "warn" } else { "accent" }
            >
                {move || {
                    if required.get() {
                        view! { <Icon name=IconName::CircleAlert /> }.into_any()
                    } else {
                        view! { <Icon name=IconName::Info /> }.into_any()
                    }
                }}
                <span>
                    {move || tt(
                        context,
                        if required.get() {
                            "FlowAISettings.endpointGuardRequired"
                        } else {
                            "FlowAISettings.endpointGuard"
                        },
                    )}
                </span>
            </div>
        </Show>
    }
}

#[component]
fn LocalFields(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    match provider {
        PROVIDER_OLLAMA => view! {
            <div class="af-set-prov-kv min-w-0">
                <label for="ollamaEndpoint" class="af-set-prov-label">
                    {move || tt(context, "Ollama endpoint")}
                </label>
                <input
                    id="ollamaEndpoint"
                    type="url"
                    autocomplete="off"
                    class="af-input af-v2-input af-v2-input--mono w-full min-w-0"
                    placeholder="http://127.0.0.1:11434"
                    prop:value=move || text(&draft_value(draft), "ollamaEndpoint")
                    on:input=move |event| {
                        edit(draft, "ollamaEndpoint", json!(event_target_value(&event)))
                    }
                />
            </div>
        }
        .into_any(),
        PROVIDER_LM_STUDIO => view! {
            <div class="af-set-prov-kv min-w-0">
                <label for="lmStudioEndpoint" class="af-set-prov-label">
                    {move || tt(context, "LM Studio endpoint")}
                </label>
                <input
                    id="lmStudioEndpoint"
                    type="url"
                    autocomplete="off"
                    class="af-input af-v2-input af-v2-input--mono w-full min-w-0"
                    placeholder="http://127.0.0.1:1234"
                    prop:value=move || text(&draft_value(draft), "lmStudioEndpoint")
                    on:input=move |event| {
                        edit(draft, "lmStudioEndpoint", json!(event_target_value(&event)))
                    }
                />
            </div>
        }
        .into_any(),
        _ => view! {
            <div class="af-set-prov-kv min-w-0">
                <label for="anthropicEndpoint" class="af-set-prov-label">
                    {move || tt(context, "FlowAISettings.anthropicCompatibleEndpoint")}
                </label>
                <div class="af-set-prov-field min-w-0">
                    <input
                        id="anthropicEndpoint"
                        type="url"
                        autocomplete="off"
                        class="af-input af-v2-input af-v2-input--mono w-full min-w-0"
                        placeholder="http://127.0.0.1:8089"
                        prop:value=move || text(&draft_value(draft), "anthropicEndpoint")
                        on:input=move |event| {
                            edit(draft, "anthropicEndpoint", json!(event_target_value(&event)))
                        }
                    />
                    <p class="af-set-prov-note">
                        {move || tt(context, "FlowAISettings.sharedEndpointHint")}
                    </p>
                </div>
            </div>
            // After the hint and as wide as the row, as in the Claude row.
            <EndpointGuard panel />
        }
        .into_any(),
    }
}

#[component]
fn Fact(
    #[prop(into)] label: TextProp,
    #[prop(into)] value: Signal<String>,
    #[prop(optional)] mono: bool,
) -> impl IntoView {
    let context = app();
    let value_class = if mono {
        "af-set-prov-mono af-set-wrap"
    } else {
        "break-words"
    };
    view! {
        <div class="min-w-0">
            <dt>{move || tt(context, &label.get())}</dt>
            <dd class=value_class>
                {move || {
                    let text = fmt_or_dash(&value.get());
                    if mono {
                        wrapped_value(&text).into_any()
                    } else {
                        text.into_any()
                    }
                }}
            </dd>
        </div>
    }
}

#[component]
fn CliFields(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    let entry = Memo::new(move |_| panel.entry(provider));
    let fact = move |read: fn(crate::state::AppContext, &Value) -> String| {
        Signal::derive(move || entry.with(|entry| read(context, entry)))
    };
    let installed = fact(|context, entry| match entry["installed"].as_bool() {
        Some(true) => {
            let version = text(entry, "version");
            if version.is_empty() {
                tt(context, "Grid.yes")
            } else {
                version
            }
        }
        Some(false) => tt(context, "FlowAISettings.statusNotInstalled"),
        None => String::new(),
    });
    let signed_in = fact(|context, entry| {
        if entry["installed"] != true {
            return String::new();
        }
        let method = match text(&entry["auth"], "method").as_str() {
            "subscription" => tt(context, "FlowAISettings.authSubscription"),
            "api_key" => tt(context, "FlowAISettings.authApiKey"),
            _ => String::new(),
        };
        [
            tt(context, sign_in_key(entry)),
            method,
            text(&entry["auth"], "account"),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    });
    let checked = fact(|context, entry| {
        let raw = text(entry, "checkedAt");
        if raw.is_empty() {
            raw
        } else {
            fmt_time(context, &raw)
        }
    });
    let sandbox = fact(|context, entry| {
        let key = match text(entry, "sandbox").as_str() {
            "enforced" => "FlowAISettings.sandboxEnforced",
            "partial" => "FlowAISettings.sandboxPartial",
            "unavailable" => "FlowAISettings.sandboxUnavailable",
            "off" => "FlowAISettings.sandboxOff",
            _ => return String::new(),
        };
        tt(context, key)
    });
    let binary = fact(|_, entry| text(entry, "binary"));
    let problem = Memo::new(move |_| entry.with(|entry| text(entry, "error")));
    // `detail` is only sent when the probe was skipped because every CLI slot was busy.
    let skipped = Memo::new(move |_| entry.with(|entry| !text(entry, "detail").is_empty()));
    let login = Signal::derive(move || entry.with(|entry| text(entry, "loginCommand")));
    view! {
        <p class="af-set-prov-explain">
            {move || format!(
                "{} {}",
                tt(context, "FlowAISettings.cliExplanation"),
                tt(context, "FlowAISettings.enableCliHint"),
            )}
        </p>
        {(provider == PROVIDER_GEMINI_ACP).then(|| view! {
            <div class="af-set-prov-kv min-w-0">
                <label for="flowai-gemini-acp-agent" class="af-set-prov-label">
                    {move || tt(context, "FlowAISettings.acpAgent")}
                </label>
                <select
                    id="flowai-gemini-acp-agent"
                    class="af-input af-v2-select w-full min-w-0"
                    prop:value=move || text(&draft_value(draft), "geminiAcpAgent")
                    on:change=move |event| {
                        edit(draft, "geminiAcpAgent", json!(event_target_value(&event)))
                    }
                >
                    <option value="gemini">"Gemini CLI"</option>
                    <option value="antigravity">"Antigravity"</option>
                </select>
            </div>
        })}
        <dl class="af-v2-facts af-set-prov-facts">
            <Fact label="FlowAISettings.installed" value=installed />
            <Fact label="FlowAISettings.signInState" value=signed_in />
            <Fact label="FlowAISettings.binary" value=binary mono=true />
            <Fact label="FlowAISettings.sandbox" value=sandbox />
            <Fact label="FlowAISettings.lastChecked" value=checked />
        </dl>
        <Show when=move || skipped.get()>
            <p class="af-set-prov-note">
                {move || tt(context, "FlowAISettings.probeSkipped")}
            </p>
        </Show>
        <Show when=move || !problem.with(String::is_empty)>
            <div class="af-notice af-notice-warn af-v2-callout" data-tone="warn">
                <Icon name=IconName::CircleAlert />
                <span class="break-words">{move || problem.get()}</span>
            </div>
        </Show>
        <Show
            when=move || !login.with(String::is_empty)
            fallback=move || view! {
                <p class="af-set-prov-note">
                    {move || tt(context, "FlowAISettings.loginPending")}
                </p>
            }
        >
            <div class="af-set-prov-field min-w-0">
                <CopyField label="FlowAISettings.loginCommand" value=login testid="flowai-login-command" />
                <p class="af-set-prov-note">
                    {move || tt(context, "FlowAISettings.loginHint")}
                </p>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_mark_for_its_kind_and_its_own_row_id() {
        let mut ids = BTreeSet::new();
        for info in PROVIDER_INFO {
            let id = row_id(info.id);
            assert!(id.starts_with("flowai-provider-"), "{}: {id}", info.id);
            assert!(ids.insert(id), "{}: {id} is used twice", info.id);
            match info.kind {
                ProviderKind::Local => {
                    assert_eq!(
                        provider_mark(info.id),
                        ProviderMark::Icon(IconName::HardDrive)
                    );
                }
                ProviderKind::Cli | ProviderKind::Cloud => {
                    assert!(matches!(provider_mark(info.id), ProviderMark::Letter(_)));
                }
            }
        }
        assert_eq!(
            provider_mark(PROVIDER_CLAUDE_CLI),
            ProviderMark::Letter("C")
        );
        assert_eq!(provider_mark(PROVIDER_CODEX_CLI), ProviderMark::Letter("X"));
        assert_eq!(provider_mark(PROVIDER_ANTHROPIC), ProviderMark::Letter("A"));
        assert_eq!(provider_mark(PROVIDER_OPENAI), ProviderMark::Letter("O"));
        assert_eq!(provider_mark(PROVIDER_GEMINI), ProviderMark::Letter("G"));
        assert_eq!(
            provider_mark("unknown-provider"),
            ProviderMark::Icon(IconName::Sparkles)
        );
    }
}
