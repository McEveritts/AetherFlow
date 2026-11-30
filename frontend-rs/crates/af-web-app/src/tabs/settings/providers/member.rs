//! What members see: the providers they may use, and the way into FlowAI.
use super::*;

/// The providers a member may chat with: the live catalog, else the permission
/// list in the redacted settings.
pub(super) fn member_providers(catalog: &Value, settings: &Value) -> Vec<&'static str> {
    if let Some(catalog) = Catalog::parse(catalog) {
        return catalog
            .providers
            .iter()
            .filter(|provider| provider.selectable)
            .map(|provider| provider.id)
            .collect();
    }
    settings["permittedAiProviders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().and_then(provider_info))
        .map(|info| info.id)
        .collect()
}

#[component]
pub(super) fn MemberSummary(draft: JsonDraft) -> impl IntoView {
    let context = app();
    let catalog = use_api_when(
        Signal::derive(move || context.can_read_area(PeerArea::Settings)),
        Signal::derive(|| "/api/v1/auth/ai/catalog".to_string()),
    );
    let providers = Memo::new(move |_| {
        catalog
            .data
            .with(|c| member_providers(c, &draft_value(draft)))
    });
    view! {
        <Section title=Signal::derive(|| "FlowAI".to_string())>
            <p class="text-sm text-[var(--af-fg-secondary)] py-3">
                {move || tt(context, crate::tabs::ai_chat::member_chat_help(&draft_value(draft)))}
            </p>
            <div class="af-provider-list" data-testid="flowai-member-providers">
                <For each=move || providers.get() key=|id| *id let:id>
                    <div class="af-provider min-w-0">
                        <SettingRow
                            title=move || provider_label(context, id)
                            hint=move || {
                                provider_info(id)
                                    .map_or_else(String::new, |info| tt(context, kind_label_key(info.kind)))
                            }
                        >
                            <Badge
                                label=Signal::derive(move || tt(context, "FlowAISettings.statusAvailable"))
                                tone="success"
                            />
                        </SettingRow>
                    </div>
                </For>
            </div>
            <div class="af-actions mt-3">
                <button
                    type="button"
                    class="af-btn"
                    data-tone="accent"
                    on:click=move |_| context.select_tab(TabId::AiChat)
                >
                    {move || tt(context, "FlowAISettings.openChat")}
                </button>
            </div>
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_see_only_selectable_or_permitted_providers() {
        let catalog = json!({"providers":[
            {"id":"ollama","selectable":true},
            {"id":"gemini","selectable":false},
        ]});
        assert_eq!(member_providers(&catalog, &Value::Null), ["ollama"]);
        assert_eq!(
            member_providers(
                &Value::Null,
                &json!({"permittedAiProviders":["lm-studio","unknown","codex-cli"]})
            ),
            ["lm-studio", "codex-cli"]
        );
        assert!(member_providers(&Value::Null, &Value::Null).is_empty());
    }
}
