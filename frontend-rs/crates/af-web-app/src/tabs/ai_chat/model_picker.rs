//! Provider and model chip plus anchored native popover for the open conversation.
use super::catalog::{self, kind_label_key, provider_label, ModelEntry};
use super::message::resolve_model_display;
use super::state::ChatState;
use super::{member_chat_help, valid_model};
use crate::state::PeerArea;
use crate::tabs::l10n::{tt, tt_with};
use af_models::ai_models::{self as ai, ProviderKind};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;

const POPOVER_ID: &str = "flowai-model-popover";
/// The model field: a select when the provider lists models, else a text input.
const MODEL_FIELD_ID: &str = "flowai-models";
const CUSTOM_MODEL_INPUT_ID: &str = "flowai-models-custom";

fn kind_icon(kind: ProviderKind) -> IconName {
    match kind {
        ProviderKind::Cli => IconName::Terminal,
        ProviderKind::Cloud => IconName::Cloud,
        ProviderKind::Local => IconName::Monitor,
    }
}

/// 1–2 letter monogram displayed inside each provider tile in the picker
/// popover; unknown providers fall back to [`kind_icon`].
pub(super) fn provider_monogram(provider: &str) -> Option<&'static str> {
    match provider {
        ai::PROVIDER_CLAUDE_CLI => Some("CC"),
        ai::PROVIDER_CODEX_CLI => Some("CX"),
        ai::PROVIDER_GEMINI_ACP => Some("GA"),
        ai::PROVIDER_GEMINI => Some("G"),
        ai::PROVIDER_OPENAI => Some("AI"),
        ai::PROVIDER_ANTHROPIC => Some("AC"),
        ai::PROVIDER_OLLAMA => Some("OL"),
        ai::PROVIDER_LM_STUDIO => Some("LM"),
        ai::PROVIDER_ANTHROPIC_LOCAL => Some("AL"),
        _ => None,
    }
}

/// Computes the next radio index for WAI-ARIA radiogroup keyboard navigation.
pub(super) fn next_radio_index(current: usize, len: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let idx = current.min(len - 1);
    match key {
        "ArrowDown" | "ArrowRight" => Some((idx + 1) % len),
        "ArrowUp" | "ArrowLeft" => Some((idx + len - 1) % len),
        "Home" => Some(0),
        "End" => Some(len - 1),
        _ => None,
    }
}

/// Roving `tabindex` rule for the provider radiogroup: the checked radio gets
/// `0`, or the first rendered radio if none is checked; all others get `-1`.
pub(super) fn is_radio_tab_stop(ordered_ids: &[&str], selected: &str, candidate: &str) -> bool {
    if selected == candidate {
        return true;
    }
    !ordered_ids.contains(&selected) && ordered_ids.first().copied() == Some(candidate)
}

/// What the header's model chip asks of the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChipState {
    /// A provider is chosen, or the viewer can still act on the chip.
    Default,
    /// Amber: a provider or a model has to be chosen.
    Warn,
    /// A member on a server with no selectable provider: nothing to act on, so
    /// the chip is neutral, disabled and opens nothing.
    Unavailable,
}

/// The chip rule. `catalog_loaded` keeps a member's chip from claiming "No
/// provider" before the server has said which providers exist.
pub(super) fn chip_state(
    is_admin: bool,
    catalog_loaded: bool,
    has_selectable_provider: bool,
    provider_chosen: bool,
    needs_model: bool,
) -> ChipState {
    if !is_admin && catalog_loaded && !has_selectable_provider {
        ChipState::Unavailable
    } else if !provider_chosen || needs_model {
        ChipState::Warn
    } else {
        ChipState::Default
    }
}

/// Whether the model field shows its "Custom model ID" entry: the operator
/// picked it, or the current id is not one the provider lists (an empty id
/// included), so the select never names a listed model that is not in use.
pub(super) fn shows_custom_model(custom_model: bool, models: &[ModelEntry], model: &str) -> bool {
    let model = model.trim();
    custom_model || !models.iter().any(|entry| entry.id == model)
}

fn hide_popover(element: &web_sys::HtmlElement) {
    if let Ok(hide) = js_sys::Reflect::get(element, &"hidePopover".into()) {
        if let Some(hide) = hide.dyn_ref::<js_sys::Function>() {
            let _ = hide.call0(element);
        }
    }
}

#[component]
pub(crate) fn ProviderPicker(state: ChatState) -> impl IntoView {
    let context = state.context;
    let ChatState {
        settings,
        provider_catalog,
        provider,
        model,
        custom_model,
        provider_ready,
        available_providers,
        catalog_loaded,
        select_provider,
        configure_provider,
        ..
    } = state;

    let chip_ref = NodeRef::<leptos::html::Button>::new();
    let popover_ref = NodeRef::<leptos::html::Div>::new();
    let radiogroup_ref = NodeRef::<leptos::html::Div>::new();
    let open = RwSignal::new(false);

    let needs_model = move || provider_ready.get() && !valid_model(&model.get());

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
        let custom = custom_model.get();
        let current = model.get();
        provider_models.with(|models| shows_custom_model(custom, models, &current))
    });
    let selected_model_option = Memo::new(move |_| {
        if show_custom_model.get() {
            catalog::CUSTOM_MODEL_OPTION.to_string()
        } else {
            model.get().trim().to_string()
        }
    });

    let chip_kind = Memo::new(move |_| {
        chip_state(
            context.is_admin(),
            catalog_loaded.get(),
            !available_providers.with(Vec::is_empty),
            !provider.with(String::is_empty),
            needs_model(),
        )
    });
    let unavailable = move || chip_kind.get() == ChipState::Unavailable;
    // The providers can disappear while the popover is open (a catalog reload);
    // the disabled chip could no longer close it.
    Effect::new(move |_| {
        if unavailable() && open.get_untracked() {
            if let Some(pop) = popover_ref.get_untracked() {
                hide_popover(&pop);
            }
        }
    });

    let chip_label = move || {
        if unavailable() {
            return tt(context, "AiChat.noProviderShort");
        }
        let current_provider = provider.get();
        if current_provider.is_empty() {
            return tt(context, "AiChat.chooseProviderShort");
        }
        let current_model = model.get();
        if provider_ready.get() && !valid_model(&current_model) {
            return tt(context, "AiChat.chooseModel");
        }
        let fallback = provider_label(context, &current_provider);
        provider_catalog.with(|cat| {
            resolve_model_display(
                cat.as_ref(),
                &current_provider,
                &current_model,
                Some(&fallback),
            )
            .unwrap_or(fallback)
        })
    };

    view! {
        <div
            class="af-v2-popover-anchor"
            on:focusout=move |event: web_sys::FocusEvent| {
                if !open.get_untracked() {
                    return;
                }
                let Some(next) = event
                    .related_target()
                    .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
                else {
                    return;
                };
                let in_popover = popover_ref
                    .get_untracked()
                    .is_some_and(|pop| pop.contains(Some(&next)));
                let in_chip = chip_ref
                    .get_untracked()
                    .is_some_and(|chip| chip.contains(Some(&next)));
                if !in_popover && !in_chip {
                    if let Some(pop) = popover_ref.get_untracked() {
                        hide_popover(&pop);
                    }
                }
            }
        >
            <button
                id="flowai-model-chip"
                node_ref=chip_ref
                type="button"
                class="af-v2-chip af-v2-flowai-model-chip"
                disabled=unavailable
                popovertarget=move || (!unavailable()).then_some(POPOVER_ID)
                aria-haspopup=move || (!unavailable()).then_some("dialog")
                aria-expanded=move || (!unavailable()).then(|| open.get().to_string())
                aria-controls=move || (!unavailable()).then_some(POPOVER_ID)
                aria-label=move || {
                    let label = chip_label();
                    tt_with(context, "AiChat.providerAndModelCurrent", &[("label", &label)])
                }
                data-tone=move || (chip_kind.get() == ChipState::Warn).then_some("warn")
                title=chip_label
            >
                <Icon name=IconName::Sparkles class="af-v2-flowai-chip-icon" />
                <span class="af-v2-flowai-chip-label">{chip_label}</span>
                <Show when=move || !unavailable()>
                    <Icon name=IconName::ChevronDown class="af-v2-flowai-chip-caret" />
                </Show>
            </button>
            <div
                id=POPOVER_ID
                node_ref=popover_ref
                popover="auto"
                role="dialog"
                tabindex="-1"
                aria-label=move || tt(context, "AiChat.providerAndModel")
                class="af-v2-popover af-v2-picker-popover af-v2-scroll"
                on:toggle=move |event: web_sys::Event| {
                    let is_open = js_sys::Reflect::get(&event, &"newState".into())
                        .ok()
                        .and_then(|val| val.as_string())
                        .is_some_and(|state| state == "open");
                    open.set(is_open);
                }
                on:keydown=move |event: web_sys::KeyboardEvent| {
                    if event.key() == "Escape" {
                        event.prevent_default();
                        event.stop_propagation();
                        if let Some(pop) = popover_ref.get_untracked() {
                            hide_popover(&pop);
                        }
                        if let Some(chip) = chip_ref.get_untracked() {
                            let _ = chip.focus();
                        }
                    }
                }
            >
                <Show when=move || !context.is_admin()>
                    <p class="af-v2-picker-help">
                        {move || tt(context, settings.data.with(member_chat_help))}
                    </p>
                </Show>

                <Show when=move || !available_providers.with(Vec::is_empty)>
                    <div
                        node_ref=radiogroup_ref
                        role="radiogroup"
                        aria-label=move || tt(context, "Provider")
                        class="af-v2-picker-groups"
                        on:keydown=move |event: web_sys::KeyboardEvent| {
                            let key = event.key();
                            let Some(group) = radiogroup_ref.get_untracked() else {
                                return;
                            };
                            let Ok(nodes) = group.query_selector_all(r#"[role="radio"]:not(:disabled)"#) else {
                                return;
                            };
                            let radios: Vec<web_sys::HtmlElement> = (0..nodes.length())
                                .filter_map(|i| nodes.item(i)?.dyn_into::<web_sys::HtmlElement>().ok())
                                .collect();
                            let active_el = web_sys::window()
                                .and_then(|w| w.document())
                                .and_then(|d| d.active_element());
                            let current = active_el
                                .as_ref()
                                .and_then(|el| {
                                    radios.iter().position(|r| r.unchecked_ref::<web_sys::Element>() == el)
                                })
                                .unwrap_or(0);
                            let Some(next) = next_radio_index(current, radios.len(), &key) else {
                                return;
                            };
                            event.prevent_default();
                            if let Some(next_id) = radios[next].get_attribute("data-provider") {
                                select_provider.run(next_id);
                            }
                            let _ = radios[next].focus();
                        }
                    >
                        {move || {
                            let available = available_providers.get();
                            let ordered_ids: Vec<&'static str> =
                                [ProviderKind::Cli, ProviderKind::Cloud, ProviderKind::Local]
                                    .into_iter()
                                    .flat_map(|kind| {
                                        available
                                            .iter()
                                            .filter(move |(_, k)| *k == kind)
                                            .map(|(id, _)| *id)
                                    })
                                    .collect();
                            [ProviderKind::Cli, ProviderKind::Cloud, ProviderKind::Local]
                                .into_iter()
                                .filter_map(|kind| {
                                    let group: Vec<&'static str> = available
                                        .iter()
                                        .filter(|(_, k)| *k == kind)
                                        .map(|(id, _)| *id)
                                        .collect();
                                    (!group.is_empty()).then(|| {
                                        let ordered_for_group = ordered_ids.clone();
                                        view! {
                                            <div class="af-v2-picker-group">
                                                <div class="af-v2-picker-group-label">
                                                    {move || tt(context, kind_label_key(kind))}
                                                </div>
                                                {group
                                                    .into_iter()
                                                    .map(|id| {
                                                        let ordered_for_tab =
                                                            ordered_for_group.clone();
                                                        let model_subtitle = move || {
                                                            if provider.get() == id {
                                                                let current = model.get();
                                                                if !current.trim().is_empty() {
                                                                    return current;
                                                                }
                                                            }
                                                            provider_catalog.with(|cat| {
                                                                cat.as_ref()
                                                                    .map(|catalog| {
                                                                        settings.data.with(|data| {
                                                                            catalog.model_for(data, id)
                                                                        })
                                                                    })
                                                                    .unwrap_or_default()
                                                            })
                                                        };
                                                        view! {
                                                            <button
                                                                type="button"
                                                                role="radio"
                                                                class="af-v2-picker-row"
                                                                data-provider=id
                                                                data-selected=move || {
                                                                    (provider.get() == id).then_some("true")
                                                                }
                                                                aria-checked=move || {
                                                                    (provider.get() == id).to_string()
                                                                }
                                                                tabindex=move || {
                                                                    let selected = provider.get();
                                                                    if is_radio_tab_stop(
                                                                        &ordered_for_tab,
                                                                        &selected,
                                                                        id,
                                                                    ) {
                                                                        "0"
                                                                    } else {
                                                                        "-1"
                                                                    }
                                                                }
                                                                disabled=move || {
                                                                    !context.can_write_area(PeerArea::Settings)
                                                                }
                                                                on:click=move |_| {
                                                                    select_provider.run(id.to_string());
                                                                }
                                                            >
                                                                <span class="af-v2-picker-icon" aria-hidden="true">
                                                                    {match provider_monogram(id) {
                                                                        Some(monogram) => {
                                                                            view! { <span>{monogram}</span> }.into_any()
                                                                        }
                                                                        None => {
                                                                            view! { <Icon name=kind_icon(kind) /> }.into_any()
                                                                        }
                                                                    }}
                                                                </span>
                                                                <span class="af-v2-picker-copy">
                                                                    <span class="af-v2-picker-name">
                                                                        {move || provider_label(context, id)}
                                                                    </span>
                                                                    <Show when=move || !model_subtitle().is_empty()>
                                                                        <span class="af-v2-picker-model">
                                                                            {model_subtitle}
                                                                        </span>
                                                                    </Show>
                                                                </span>
                                                                <span class="af-v2-picker-check-slot" aria-hidden="true">
                                                                    <Show when=move || provider.get() == id>
                                                                        <Icon name=IconName::Check class="af-v2-picker-check" />
                                                                    </Show>
                                                                </span>
                                                            </button>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </div>
                                        }
                                    })
                                })
                                .collect_view()
                        }}
                    </div>
                </Show>

                <Show when=move || available_providers.with(Vec::is_empty) && context.is_admin()>
                    <p class="af-v2-picker-help">
                        {move || tt(context, "AiChat.chooseProvider")}
                    </p>
                </Show>

                <Show when=move || !provider.with(String::is_empty)>
                    <hr class="af-v2-divider" />
                    <Show
                        when=move || has_model_options.get()
                        fallback=move || {
                            view! {
                                <div class="af-v2-picker-field">
                                    <label for=MODEL_FIELD_ID class="af-v2-picker-field-label">
                                        {move || tt(context, "Inference model ID")}
                                    </label>
                                    <input
                                        id=MODEL_FIELD_ID
                                        class="af-v2-input af-v2-input--mono"
                                        autocomplete="off"
                                        disabled=move || !context.can_write_area(PeerArea::Settings)
                                        prop:value=move || model.get()
                                        on:input=move |event| model.set(event_target_value(&event))
                                    />
                                </div>
                            }
                        }
                    >
                        <div class="af-v2-picker-field">
                            <label for=MODEL_FIELD_ID class="af-v2-picker-field-label">
                                {move || tt(context, "Inference model ID")}
                            </label>
                            <span class="af-v2-picker-select-wrap">
                                <select
                                    id=MODEL_FIELD_ID
                                    class="af-v2-input af-v2-picker-select"
                                    disabled=move || !context.can_write_area(PeerArea::Settings)
                                    prop:value=move || selected_model_option.get()
                                    on:change=move |event| {
                                        let next = event_target_value(&event);
                                        if next == catalog::CUSTOM_MODEL_OPTION {
                                            custom_model.set(true);
                                            catalog::focus_element_by_id(CUSTOM_MODEL_INPUT_ID);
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
                                                let label = catalog::format_model_option(&entry);
                                                let id = entry.id;
                                                let selected_id = id.clone();
                                                view! {
                                                    <option
                                                        value=id
                                                        selected=move || {
                                                            selected_model_option.get() == selected_id
                                                        }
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
                                <Icon name=IconName::ChevronDown class="af-v2-select-chev" />
                            </span>
                        </div>
                        <Show when=move || show_custom_model.get()>
                            <div class="af-v2-picker-field">
                                <label for=CUSTOM_MODEL_INPUT_ID class="af-v2-picker-field-label">
                                    {move || tt(context, "FlowAISettings.customModelLabel")}
                                </label>
                                <input
                                    id=CUSTOM_MODEL_INPUT_ID
                                    class="af-v2-input af-v2-input--mono"
                                    autocomplete="off"
                                    disabled=move || !context.can_write_area(PeerArea::Settings)
                                    placeholder=move || {
                                        tt(context, "FlowAISettings.customModelPlaceholder")
                                    }
                                    prop:value=move || model.get()
                                    on:input=move |event| model.set(event_target_value(&event))
                                />
                            </div>
                        </Show>
                    </Show>
                </Show>

                <Show when=move || {
                    context.is_admin()
                        && settings.data.with(Value::is_object)
                        && context.can_write_area(PeerArea::Settings)
                }>
                    <hr class="af-v2-divider" />
                    <button
                        type="button"
                        class="af-v2-picker-link"
                        on:click=move |_| {
                            if let Some(pop) = popover_ref.get_untracked() {
                                hide_popover(&pop);
                            }
                            configure_provider.run(provider.get_untracked());
                        }
                    >
                        <Icon name=IconName::SlidersHorizontal />
                        <span>
                            {move || {
                                tt(
                                    context,
                                    if available_providers.with(Vec::is_empty) {
                                        "Configure in Settings"
                                    } else {
                                        "AiChat.manageProviders"
                                    },
                                )
                            }}
                        </span>
                    </button>
                </Show>
            </div>
        </div>
    }
}
