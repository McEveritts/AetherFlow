//! The "Default assistant" section: provider, model and system prompt.
use super::*;
use crate::tabs::ai_chat::catalog::{
    focus_element_by_id, format_model_option, ModelEntry, CUSTOM_MODEL_OPTION,
};
use af_models::ai_models::MODEL_PRESETS;
use std::collections::HashSet;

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

fn model_option_groups(catalog: &Catalog, provider: &str) -> Vec<(&'static str, Vec<ModelEntry>)> {
    if provider.is_empty() {
        let mut seen = HashSet::new();
        catalog
            .providers
            .iter()
            .filter(|entry| {
                (entry.kind == ProviderKind::Cloud
                    || (entry.kind == ProviderKind::Local
                        && (entry.selectable || entry.models.iter().any(|m| m.discovered))))
                    && !entry.models.is_empty()
            })
            .filter_map(|entry| {
                let models: Vec<ModelEntry> = entry
                    .models
                    .iter()
                    .filter(|model| seen.insert(model.id.clone()))
                    .cloned()
                    .collect();
                (!models.is_empty()).then_some((entry.id, models))
            })
            .collect()
    } else {
        catalog
            .provider(provider)
            .filter(|entry| !entry.models.is_empty())
            .map(|entry| vec![(entry.id, entry.models.clone())])
            .unwrap_or_default()
    }
}

fn choose_provider(panel: Panel, next: String, custom_mode: RwSignal<bool>) {
    custom_mode.set(false);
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
    let custom_mode = RwSignal::new(false);
    Effect::new(move |was_dirty: Option<bool>| {
        let dirty = draft.with(|d| d.is_dirty());
        if was_dirty == Some(true) && !dirty {
            custom_mode.set(false);
        }
        dirty
    });
    let option_groups = Memo::new(move |_| {
        let provider = selected.get();
        let catalog = panel.catalog();
        model_option_groups(&catalog, &provider)
    });
    let has_options = Memo::new(move |_| option_groups.with(|groups| !groups.is_empty()));
    let current_model = Memo::new(move |_| text(&draft_value(draft), "aiModel"));
    let is_listed = Memo::new(move |_| {
        let current = current_model.get();
        let trimmed = current.trim();
        option_groups.with(|groups| {
            groups
                .iter()
                .any(|(_, models)| models.iter().any(|model| model.id == trimmed))
        })
    });
    let show_custom_input = Memo::new(move |_| custom_mode.get() || !is_listed.get());
    let select_value = Memo::new(move |_| {
        if show_custom_input.get() {
            CUSTOM_MODEL_OPTION.to_string()
        } else {
            current_model.get().trim().to_string()
        }
    });
    let apply_model = move |model: String| {
        edit(draft, "aiModel", json!(model));
        if is_local(&selected.get_untracked()) {
            edit(draft, "localModel", json!(model));
        }
    };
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
                        on:change=move |event| choose_provider(panel, event_target_value(&event), custom_mode)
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
                <div class="min-w-0 space-y-2">
                    <div class="min-w-0">
                        <label
                            for="flowai-default-model"
                            class="block text-xs text-[var(--af-fg-muted)] mb-1.5"
                        >
                            {move || tt(context, "FlowAISettings.defaultModel")}
                        </label>
                        {move || {
                            if has_options.get() {
                                view! {
                                    <select
                                        id="flowai-default-model"
                                        class="af-input w-full min-w-0"
                                        aria-invalid=move || issue.with(Option::is_some).to_string()
                                        prop:value=move || select_value.get()
                                        on:change=move |event| {
                                            let next = event_target_value(&event);
                                            if next == CUSTOM_MODEL_OPTION {
                                                custom_mode.set(true);
                                                focus_element_by_id("flowai-default-model-custom");
                                            } else {
                                                custom_mode.set(false);
                                                apply_model(next);
                                            }
                                        }
                                    >
                                        {move || {
                                            let groups = option_groups.get();
                                            let grouped = selected.with(String::is_empty);
                                            if grouped {
                                                groups
                                                    .into_iter()
                                                    .map(|(group_id, models)| {
                                                        view! {
                                                            <optgroup label=move || provider_label(context, group_id)>
                                                                {models
                                                                    .into_iter()
                                                                    .map(|model| {
                                                                        let id = model.id.clone();
                                                                        let selected_id = id.clone();
                                                                        let label = format_model_option(&model);
                                                                        view! {
                                                                            <option
                                                                                value=id
                                                                                selected=move || select_value.get() == selected_id
                                                                            >
                                                                                {label}
                                                                            </option>
                                                                        }
                                                                    })
                                                                    .collect_view()}
                                                            </optgroup>
                                                        }
                                                    })
                                                    .collect_view()
                                                    .into_any()
                                            } else {
                                                groups
                                                    .into_iter()
                                                    .flat_map(|(_, models)| models)
                                                    .map(|model| {
                                                        let id = model.id.clone();
                                                        let selected_id = id.clone();
                                                        let label = format_model_option(&model);
                                                        view! {
                                                            <option
                                                                value=id
                                                                selected=move || select_value.get() == selected_id
                                                            >
                                                                {label}
                                                            </option>
                                                        }
                                                    })
                                                    .collect_view()
                                                    .into_any()
                                            }
                                        }}
                                        <option
                                            value=CUSTOM_MODEL_OPTION
                                            selected=move || show_custom_input.get()
                                        >
                                            {move || tt(context, "FlowAISettings.customModelOption")}
                                        </option>
                                    </select>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <input
                                        id="flowai-default-model"
                                        class="af-input w-full min-w-0 font-mono"
                                        autocomplete="off"
                                        aria-invalid=move || issue.with(Option::is_some).to_string()
                                        prop:value=move || current_model.get()
                                        on:input=move |event| apply_model(event_target_value(&event))
                                    />
                                }
                                .into_any()
                            }
                        }}
                    </div>
                    <Show when=move || has_options.get() && show_custom_input.get()>
                        <div class="min-w-0">
                            <label
                                for="flowai-default-model-custom"
                                class="block text-xs text-[var(--af-fg-muted)] mb-1.5"
                            >
                                {move || tt(context, "FlowAISettings.customModelLabel")}
                            </label>
                            <input
                                id="flowai-default-model-custom"
                                class="af-input w-full min-w-0 font-mono"
                                autocomplete="off"
                                placeholder=move || tt(context, "FlowAISettings.customModelPlaceholder")
                                aria-invalid=move || issue.with(Option::is_some).to_string()
                                prop:value=move || current_model.get()
                                on:input=move |event| apply_model(event_target_value(&event))
                            />
                        </div>
                    </Show>
                </div>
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

    #[test]
    fn option_groups_filter_by_provider_and_deduplicate_in_automatic_mode() {
        let catalog = Catalog::parse(&json!({
            "defaultProvider":"gemini","defaultModel":DEFAULT_GEMINI,
            "providers":[
                {"id":"gemini","kind":"cloud","models":[
                    {"id":"gemini-4-neon","label":"Gemini 4 Neon","default":true},
                    {"id":"gemini-4-carbon","label":"Gemini 4 Carbon"}
                ]},
                {"id":"openai","kind":"cloud","models":[
                    {"id":"gpt-6.2-sol","label":"GPT-6.2 Sol","default":true},
                    {"id":"gemini-4-neon","label":"Duplicate"}
                ]},
                {"id":"claude-cli","kind":"cli","models":[
                    {"id":"opus","label":"Opus"}
                ]},
                {"id":"ollama","kind":"local","selectable":false,"models":[
                    {"id":"llama3.2:latest","label":"llama3.2:latest","discovered":false}
                ]},
                {"id":"lm-studio","kind":"local","selectable":false,"models":[
                    {"id":"qwen3-coder","label":"qwen3-coder","discovered":true}
                ]}
            ]
        }))
        .unwrap();

        let auto = model_option_groups(&catalog, "");
        assert_eq!(auto.len(), 3);
        assert_eq!(auto[0].0, "gemini");
        assert_eq!(auto[0].1.len(), 2);
        assert_eq!(auto[1].0, "openai");
        assert_eq!(
            auto[1].1.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-6.2-sol"]
        );
        assert_eq!(auto[2].0, "lm-studio");

        let gemini_only = model_option_groups(&catalog, "gemini");
        assert_eq!(gemini_only.len(), 1);
        assert_eq!(gemini_only[0].0, "gemini");
        assert_eq!(gemini_only[0].1.len(), 2);

        assert_eq!(model_option_groups(&catalog, "ollama").len(), 1);
    }
}
