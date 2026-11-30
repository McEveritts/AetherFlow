//! One provider row: status, "Test", the actions menu and the expandable fields.
use super::*;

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

fn row_hint(panel: Panel, provider: &'static str) -> String {
    let context = panel.context;
    let value = draft_value(panel.draft);
    match provider_info(provider).map(|info| info.kind) {
        Some(ProviderKind::Cloud) => panel.key_status(provider).describe(context),
        Some(ProviderKind::Local) => {
            let endpoint = match provider {
                PROVIDER_OLLAMA => text(&value, "ollamaEndpoint"),
                PROVIDER_LM_STUDIO => text(&value, "lmStudioEndpoint"),
                _ => text(&value, "anthropicEndpoint"),
            };
            if endpoint.trim().is_empty() {
                tt(context, "FlowAISettings.defaultEndpoint")
            } else {
                endpoint
            }
        }
        _ => {
            if panel.badge(provider).0 == "FlowAISettings.statusOff" {
                return tt(context, "FlowAISettings.cliOffHint");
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
                tt(context, "FlowAISettings.cliHint")
            } else {
                facts.join(" · ")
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
            class="af-provider min-w-0"
            id=row_id(provider)
            data-testid=format!("provider-row-{provider}")
            tabindex="-1"
        >
            <SettingRow title=move || name.get() hint=move || hint.get()>
                <div class="af-actions">
                    {move || {
                        let (label, tone) = badge.get();
                        view! { <Badge label=Signal::derive(move || tt(context, label)) tone=tone /> }
                    }}
                    <button
                        type="button"
                        class="af-btn"
                        data-tone="accent"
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
            </SettingRow>
            <TestResult panel provider />
            <Show when=move || open.get()>
                <div class="af-subsection af-provider-panel space-y-4">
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
                        <p role="status" class="af-notice af-notice-ok text-sm mb-3">
                            {move || tt_with(
                                context,
                                "FlowAISettings.testSucceeded",
                                &[("provider", &provider_label(context, provider))],
                            )}
                        </p>
                    }
                    .into_any(),
                    Some(error) => {
                        let detail = errors::detail(&error);
                        let code = error.code.clone();
                        view! {
                            <div role="alert" class="af-notice af-notice-danger text-sm mb-3 space-y-1">
                                <p>{move || errors::user_message(context, &error, provider)}</p>
                                {code.map(|code| view! { <p class="font-mono text-xs break-all">{code}</p> })}
                                {detail.map(|detail| view! {
                                    <pre class="af-code p-3 text-xs whitespace-pre-wrap break-all">{detail}</pre>
                                })}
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
        <div class="min-w-0 space-y-2">
            <label class="block min-w-0">
                <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                    {move || tt(context, label)}
                </span>
                <input
                    id=field
                    type=move || if visible.get() { "text" } else { "password" }
                    autocomplete="new-password"
                    class="af-input w-full"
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
            </label>
            <p
                data-testid=format!("key-status-{provider}")
                class=move || {
                    if matches!(status.get(), KeyStatus::ClearOnSave | KeyStatus::NewUnsaved) {
                        "text-xs text-[var(--af-status-warn)]"
                    } else {
                        "text-xs text-[var(--af-fg-muted)]"
                    }
                }
            >
                {move || status.get().describe(context)}
            </p>
            <Show when=move || status.get() == KeyStatus::ClearOnSave>
                <p class="text-xs text-[var(--af-fg-muted)]">
                    {move || tt(context, "FlowAISettings.testUsesSavedKey")}
                </p>
            </Show>
            <div class="af-actions">
                <button
                    type="button"
                    class="af-btn"
                    aria-pressed=move || visible.get().to_string()
                    on:click=move |_| visible.update(|v| *v = !*v)
                >
                    {move || tt(context, "Show entered key")}
                </button>
            </div>
        </div>
        {(provider == PROVIDER_ANTHROPIC).then(|| view! {
            <DraftInput
                draft
                id="anthropicCloudEndpoint"
                field="anthropicEndpoint"
                label="Claude / Anthropic endpoint"
                placeholder=DEFAULT_ANTHROPIC_ENDPOINT
                kind="url"
            />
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
            <p
                role="note"
                data-testid="anthropic-endpoint-guard"
                class=move || {
                    if required.get() {
                        "af-notice af-notice-danger text-sm"
                    } else {
                        "af-notice af-notice-info text-sm"
                    }
                }
            >
                {move || tt(
                    context,
                    if required.get() {
                        "FlowAISettings.endpointGuardRequired"
                    } else {
                        "FlowAISettings.endpointGuard"
                    },
                )}
            </p>
        </Show>
    }
}

#[component]
fn LocalFields(panel: Panel, provider: &'static str) -> impl IntoView {
    let draft = panel.draft;
    match provider {
        PROVIDER_OLLAMA => view! {
            <DraftInput draft id="ollamaEndpoint" field="ollamaEndpoint" label="Ollama endpoint" kind="url" />
        }
        .into_any(),
        PROVIDER_LM_STUDIO => view! {
            <DraftInput draft id="lmStudioEndpoint" field="lmStudioEndpoint" label="LM Studio endpoint" kind="url" />
        }
        .into_any(),
        _ => view! {
            <DraftInput
                draft
                id="anthropicEndpoint"
                field="anthropicEndpoint"
                label="FlowAISettings.anthropicCompatibleEndpoint"
                kind="url"
            />
            <p class="text-xs text-[var(--af-fg-muted)]">
                {move || tt(panel.context, "FlowAISettings.sharedEndpointHint")}
            </p>
            <EndpointGuard panel />
        }
        .into_any(),
    }
}

#[component]
fn Fact(#[prop(into)] label: TextProp, #[prop(into)] value: Signal<String>) -> impl IntoView {
    let context = app();
    view! {
        <div class="min-w-0">
            <dt class="af-caps">{move || tt(context, &label.get())}</dt>
            <dd class="text-sm break-words">{move || fmt_or_dash(&value.get())}</dd>
        </div>
    }
}

#[component]
fn CliFields(panel: Panel, provider: &'static str) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    let field = cli_enabled_field(provider).unwrap_or("claudeCliEnabled");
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
        <p class="text-sm text-[var(--af-fg-secondary)]">
            {move || tt(context, "FlowAISettings.cliExplanation")}
        </p>
        <DraftSwitch
            draft
            field
            input_id=field
            label=move || tt_with(
                context,
                "FlowAISettings.enableProvider",
                &[("provider", &provider_label(context, provider))],
            )
            hint="FlowAISettings.enableCliHint"
        />
        {(provider == PROVIDER_GEMINI_ACP).then(|| view! {
            <DraftSelect
                draft
                field="geminiAcpAgent"
                label="FlowAISettings.acpAgent"
                options=vec![("gemini", "Gemini CLI"), ("antigravity", "Antigravity")]
            />
        })}
        <dl class="grid min-w-0 gap-x-6 gap-y-3 @min-[40rem]/dashboard:grid-cols-2">
            <Fact label="FlowAISettings.installed" value=installed />
            <Fact label="FlowAISettings.signInState" value=signed_in />
            <Fact label="FlowAISettings.binary" value=binary />
            <Fact label="FlowAISettings.sandbox" value=sandbox />
            <Fact label="FlowAISettings.lastChecked" value=checked />
        </dl>
        <Show when=move || skipped.get()>
            <p class="text-xs text-[var(--af-fg-muted)]">
                {move || tt(context, "FlowAISettings.probeSkipped")}
            </p>
        </Show>
        <Show when=move || !problem.with(String::is_empty)>
            <p class="af-notice af-notice-warn text-sm break-words">{move || problem.get()}</p>
        </Show>
        <Show
            when=move || !login.with(String::is_empty)
            fallback=move || view! {
                <p class="text-xs text-[var(--af-fg-muted)]">
                    {move || tt(context, "FlowAISettings.loginPending")}
                </p>
            }
        >
            <div class="space-y-1">
                <CopyField label="FlowAISettings.loginCommand" value=login testid="flowai-login-command" />
                <p class="text-xs text-[var(--af-fg-muted)]">
                    {move || tt(context, "FlowAISettings.loginHint")}
                </p>
            </div>
        </Show>
    }
}
