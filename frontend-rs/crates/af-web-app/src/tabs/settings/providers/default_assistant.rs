//! The "Default assistant" section: provider, model and system prompt.
use super::*;
use af_models::ai_models::MODEL_PRESETS;

/// The explicit default provider and a model that provider can't serve.
pub(super) fn default_model_issue(value: &Value) -> Option<(String, String)> {
    let provider = text(value, "aiProvider");
    let model = text(value, "aiModel").trim().to_string();
    (!provider.is_empty() && !model.is_empty() && !model_matches_provider(&provider, &model))
        .then_some((provider, model))
}

/// Only a change to the pairing blocks a save, so a stored mismatch never holds
/// unrelated edits hostage.
pub(in crate::tabs::settings) fn blocks_save<'a>(
    value: &Value,
    mut dirty: impl Iterator<Item = &'a str>,
) -> bool {
    default_model_issue(value).is_some()
        && dirty.any(|field| field == "/aiModel" || field == "/aiProvider")
}

/// The model to keep or substitute when the default provider changes.
pub(super) fn model_for_switch(
    provider: &str,
    current: &str,
    value: &Value,
    catalog: &Catalog,
) -> String {
    let current = current.trim();
    let Some(info) = provider_info(provider) else {
        return current.to_string();
    };
    let keeps = if info.kind == ProviderKind::Local {
        // A vendor's model id is never what a local runtime serves.
        crate::tabs::ai_chat::valid_model(current)
            && cloud_provider_for_model(current).is_none()
            && !MODEL_PRESETS.iter().any(|preset| preset.id == current)
    } else {
        model_matches_provider(provider, current)
    };
    if keeps {
        return current.to_string();
    }
    // The catalog's overall default belongs to the saved settings; a switch
    // starts from the new provider's own choice.
    let mut catalog = catalog.clone();
    catalog.default_provider.clear();
    if info.kind == ProviderKind::Local {
        crate::tabs::ai_chat::catalog::configured_local_model(value, provider)
            .or_else(|| {
                catalog
                    .models(provider)
                    .iter()
                    .find(|model| model.discovered)
                    .map(|model| model.id.clone())
            })
            .unwrap_or_default()
    } else {
        catalog.model_for(value, provider)
    }
}

fn is_local(provider: &str) -> bool {
    provider_info(provider).is_some_and(|info| info.kind == ProviderKind::Local)
}

fn choose_provider(panel: Panel, next: String) {
    let draft = panel.draft;
    let value = draft.with_untracked(|d| d.value().unwrap_or(Value::Null));
    let previous = text(&value, "aiProvider");
    let current = text(&value, "aiModel");
    let model = model_for_switch(&next, &current, &value, &panel.catalog_untracked());
    edit(draft, "aiProvider", json!(next));
    if model != current {
        edit(draft, "aiModel", json!(model));
    }
    if is_local(&next) {
        // Local routing reads these, so they follow the chosen default.
        edit(draft, "localProvider", json!(next));
        edit(draft, "localModel", json!(model));
    } else if is_local(&previous) {
        for field in ["localProvider", "localModel"] {
            let saved = draft.with_untracked(|d| d.baseline()[field].clone());
            edit(draft, field, saved);
        }
    }
}

#[component]
pub(super) fn DefaultAssistant(panel: Panel) -> impl IntoView {
    let context = app();
    let draft = panel.draft;
    let selected = Memo::new(move |_| text(&draft_value(draft), "aiProvider"));
    let issue = Memo::new(move |_| default_model_issue(&draft_value(draft)));
    view! {
        <Section title=Signal::derive(move || tt(context, "FlowAISettings.defaultAssistant"))>
            <div class="grid min-w-0 gap-x-5 gap-y-4 @min-[40rem]/dashboard:grid-cols-2 pt-3">
                <label class="block min-w-0">
                    <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                        {move || tt(context, "FlowAISettings.defaultProvider")}
                    </span>
                    <select
                        id="flowai-default-provider"
                        class="af-input w-full min-w-0"
                        prop:value=move || selected.get()
                        on:change=move |event| choose_provider(panel, event_target_value(&event))
                    >
                        <option value="" selected=move || selected.with(String::is_empty)>
                            {move || tt(context, "FlowAISettings.automatic")}
                        </option>
                        {move || {
                            PROVIDER_INFO
                                .iter()
                                .filter(|info| {
                                    selected.with(|current| current == info.id)
                                        || panel.available(info.id)
                                })
                                .map(|info| {
                                    let id = info.id;
                                    view! {
                                        <option value=id selected=move || selected.with(|s| s == id)>
                                            {move || {
                                                format!(
                                                    "{} — {}",
                                                    provider_label(context, id),
                                                    tt(context, panel.badge(id).0),
                                                )
                                            }}
                                        </option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                </label>
                <label class="block min-w-0">
                    <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                        {move || tt(context, "FlowAISettings.defaultModel")}
                    </span>
                    <input
                        id="flowai-default-model"
                        class="af-input w-full min-w-0 font-mono"
                        list="settings-model-presets"
                        autocomplete="off"
                        aria-invalid=move || issue.with(Option::is_some).to_string()
                        prop:value=move || text(&draft_value(draft), "aiModel")
                        on:input=move |event| {
                            let model = event_target_value(&event);
                            edit(draft, "aiModel", json!(model));
                            if is_local(&selected.get_untracked()) {
                                edit(draft, "localModel", json!(model));
                            }
                        }
                    />
                </label>
                <datalist id="settings-model-presets">
                    {move || {
                        let provider = selected.get();
                        let catalog = panel.catalog();
                        catalog
                            .providers
                            .iter()
                            .filter(|entry| {
                                if provider.is_empty() {
                                    // Automatic routing infers cloud and local models.
                                    entry.kind != ProviderKind::Cli
                                } else {
                                    entry.id == provider
                                }
                            })
                            .flat_map(|entry| entry.models.iter())
                            .map(|model| {
                                view! { <option value=model.id.clone()>{model.label.clone()}</option> }
                            })
                            .collect_view()
                    }}
                </datalist>
            </div>
            <p class="text-xs text-[var(--af-fg-muted)] mt-2">
                {move || tt(
                    context,
                    if selected.with(String::is_empty) {
                        "FlowAISettings.automaticHint"
                    } else {
                        "FlowAISettings.modelHint"
                    },
                )}
            </p>
            {move || {
                issue
                    .get()
                    .map(|(provider, model)| {
                        view! {
                            <p role="alert" class="af-notice af-notice-danger text-sm mt-2">
                                {move || tt_with(
                                    context,
                                    "FlowAISettings.modelMismatch",
                                    &[
                                        ("model", &model),
                                        ("provider", &provider_label(context, &provider)),
                                    ],
                                )}
                            </p>
                        }
                    })
            }}
            <Show when=move || selected.with(String::is_empty)>
                <details class="min-w-0 mt-2">
                    <summary class="af-disclosure">
                        {move || tt(context, "FlowAISettings.localRouting")}
                    </summary>
                    <p class="text-xs text-[var(--af-fg-muted)] mb-3">
                        {move || tt(context, "FlowAISettings.localRoutingHint")}
                    </p>
                    <div class="grid min-w-0 gap-x-5 gap-y-4 @min-[40rem]/dashboard:grid-cols-2">
                        <DraftSelect
                            draft
                            field="localProvider"
                            label="Local runtime"
                            options=vec![
                                ("", "Cloud provider"),
                                ("ollama", "Ollama"),
                                ("lm-studio", "LM Studio"),
                                ("anthropic-local", "FlowAISettings.anthropicCompatible"),
                            ]
                        />
                        <DraftInput
                            draft
                            field="localModel"
                            label="Local model"
                            placeholder="Installed model identifier"
                        />
                    </div>
                </details>
            </Show>
            <details class="min-w-0 mt-2">
                <summary class="af-disclosure">
                    {move || tt(context, "FlowAISettings.systemPrompt")}
                </summary>
                <textarea
                    id="flowai-system-prompt"
                    rows="4"
                    class="af-input w-full"
                    aria-label=move || tt(context, "FlowAISettings.systemPrompt")
                    prop:value=move || text(&draft_value(draft), "systemPrompt")
                    on:input=move |event| {
                        edit(draft, "systemPrompt", json!(event_target_value(&event)))
                    }
                ></textarea>
            </details>
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_models::ai_models::{DEFAULT_CLAUDE, DEFAULT_GEMINI, DEFAULT_OPENAI};

    #[test]
    fn a_mismatched_default_model_blocks_only_a_change_to_the_pairing() {
        let bad = json!({"aiProvider":"openai","aiModel":DEFAULT_GEMINI});
        assert_eq!(
            default_model_issue(&bad),
            Some(("openai".into(), DEFAULT_GEMINI.into()))
        );
        assert!(blocks_save(&bad, ["/aiModel"].into_iter()));
        assert!(blocks_save(&bad, ["/aiProvider"].into_iter()));
        assert!(!blocks_save(&bad, ["/ollamaEndpoint"].into_iter()));
        for fine in [
            json!({"aiProvider":"","aiModel":DEFAULT_GEMINI}),
            json!({"aiProvider":"openai","aiModel":DEFAULT_OPENAI}),
            json!({"aiProvider":"claude-cli","aiModel":"opus"}),
            json!({"aiProvider":"ollama","aiModel":"llama3.2:latest"}),
            // The shared save rejects an empty model with its own message.
            json!({"aiProvider":"openai","aiModel":""}),
        ] {
            assert!(default_model_issue(&fine).is_none(), "{fine}");
        }
    }

    #[test]
    fn switching_provider_keeps_a_compatible_model_and_replaces_the_rest() {
        let catalog = Catalog::parse(&json!({
            "defaultProvider":"gemini","defaultModel":DEFAULT_GEMINI,
            "providers":[
                {"id":"ollama","kind":"local","models":[{"id":"qwen3:8b","discovered":true}]},
                {"id":"openai","kind":"cloud","models":[]},
                {"id":"claude-cli","kind":"cli","models":[]},
                {"id":"anthropic-local","kind":"local","models":[]},
            ]
        }))
        .unwrap();
        let none = json!({});
        let switch =
            |provider: &str, current: &str| model_for_switch(provider, current, &none, &catalog);
        assert_eq!(switch("openai", DEFAULT_GEMINI), DEFAULT_OPENAI);
        assert_eq!(switch("openai", "gpt-4o"), "gpt-4o");
        assert_eq!(switch("claude-cli", DEFAULT_CLAUDE), DEFAULT_CLAUDE);
        assert_eq!(switch("claude-cli", DEFAULT_OPENAI), DEFAULT_CLAUDE);
        assert_eq!(switch("ollama", DEFAULT_GEMINI), "qwen3:8b");
        assert_eq!(switch("ollama", "my-own:7b"), "my-own:7b");
        assert_eq!(switch("anthropic-local", DEFAULT_CLAUDE), "");
        assert_eq!(switch("", DEFAULT_OPENAI), DEFAULT_OPENAI);
        assert_eq!(
            model_for_switch(
                "anthropic-local",
                "opus",
                &json!({"localProvider":"anthropic-local","localModel":"mine"}),
                &catalog
            ),
            "mine"
        );
    }
}
