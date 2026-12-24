//! What members see: the providers they may use, and the way into FlowAI.
use super::*;

/// The providers a member may chat with: the live catalog, else the permission
/// list in the redacted settings.
pub(super) fn member_providers(catalog: Option<&AiCatalog>, settings: &Value) -> Vec<&'static str> {
    if let Some(catalog) = catalog {
        return Catalog::from_api(catalog)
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
    let catalog = use_api_typed_when::<Option<AiCatalog>>(
        Signal::derive(move || context.can_read_area(PeerArea::Settings)),
        Signal::derive(|| "/api/v1/auth/ai/catalog".to_string()),
    );
    let providers = Memo::new(move |_| {
        catalog
            .data
            .with(|c| member_providers(c.as_ref(), &draft_value(draft)))
    });
    let open_chat = ViewFn::from(move || {
        view! {
            <button
                type="button"
                class="af-btn af-v2-btn--sm"
                on:click=move |_| context.select_tab(TabId::AiChat)
            >
                {move || tt(context, "FlowAISettings.openChat")}
            </button>
        }
    });
    view! {
        <div class="af-set-prov-member min-w-0">
            <SettingsCallout tone="accent" class="af-notice af-notice-info">
                {move || tt(context, crate::tabs::ai_chat::member_chat_help(&draft_value(draft)))}
            </SettingsCallout>
            <DecodeFeedback resource=catalog />
            <SettingsGroup
                title="FlowAISettings.availableToYou"
                tools=open_chat
                panel=false
            >
                <div
                    class=move || {
                        if providers.with(Vec::is_empty) {
                            "af-provider-list"
                        } else {
                            "af-provider-list af-v2-panel af-set-list"
                        }
                    }
                    data-testid="flowai-member-providers"
                >
                    <For each=move || providers.get() key=|id| *id let:id>
                        <div class="af-provider af-set-item min-w-0">
                            <ProviderMarkBadge provider=id />
                            <div class="af-set-item-body min-w-0">
                                <div class="af-set-item-name">
                                    <span class="af-item-title">
                                        {move || provider_label(context, id)}
                                    </span>
                                    <ProviderChip
                                        label=Signal::derive(move || {
                                            tt(context, "FlowAISettings.statusAvailable")
                                        })
                                        tone=Signal::derive(|| Some("ok"))
                                        dot=Signal::derive(|| true)
                                    />
                                </div>
                                <p class="af-set-item-sub break-words">
                                    {move || {
                                        provider_info(id).map_or_else(String::new, |info| {
                                            tt(context, kind_label_key(info.kind))
                                        })
                                    }}
                                </p>
                            </div>
                        </div>
                    </For>
                </div>
            </SettingsGroup>
        </div>
    }
}
