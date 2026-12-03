//! The FlowAI provider catalog: `GET /api/v1/auth/ai/catalog`, with a fallback
//! built from the `af_models` presets and the settings capability lists for
//! servers that don't serve it.
use super::{configured_selection, provider_selectable, text, valid_model, PROVIDERS};
use crate::state::AppContext;
use crate::tabs::l10n::tt;
use af_models::ai_models::{self as ai, ProviderKind};
use leptos::prelude::request_animation_frame;
use serde_json::Value;
use wasm_bindgen::JsCast;

/// Synthetic `<option>` value switching the model picker into custom text entry.
/// Contains a space, so it can never collide with a valid model identifier.
pub(crate) const CUSTOM_MODEL_OPTION: &str = "custom model";

pub(crate) fn format_model_option(entry: &ModelEntry) -> String {
    if entry.label != entry.id {
        format!("{} · {}", entry.label, entry.id)
    } else {
        entry.id.clone()
    }
}

pub(crate) fn focus_element_by_id(id: &'static str) {
    request_animation_frame(move || {
        if let Some(element) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(id))
            .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = element.focus();
        }
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelEntry {
    pub id: String,
    pub label: String,
    pub default: bool,
    pub discovered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProviderEntry {
    pub id: &'static str,
    pub kind: ProviderKind,
    pub configured: bool,
    pub selectable: bool,
    pub models: Vec<ModelEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Catalog {
    pub default_provider: String,
    pub default_model: String,
    pub providers: Vec<ProviderEntry>,
}

/// The translated display name. Provider names are brands, apart from the
/// generic "Anthropic-compatible" runtime.
pub(crate) fn provider_label(context: AppContext, id: &str) -> String {
    if id == ai::PROVIDER_ANTHROPIC_LOCAL {
        return tt(context, "FlowAISettings.anthropicCompatible");
    }
    ai::provider_info(id).map_or_else(|| id.to_string(), |info| info.label.to_string())
}

/// The translation key naming a group of providers.
pub(crate) fn kind_label_key(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Cli => "FlowAISettings.groupCli",
        ProviderKind::Cloud => "FlowAISettings.groupCloud",
        ProviderKind::Local => "FlowAISettings.groupLocal",
    }
}

/// The model suggested for a local runtime when the server discovered none.
/// An Anthropic-compatible server has no conventional model, so it has none.
fn local_fallback_model(provider: &str) -> Option<&'static str> {
    match provider {
        ai::PROVIDER_OLLAMA => Some("llama3.2:latest"),
        ai::PROVIDER_LM_STUDIO => Some("qwen2.5-coder-7b-instruct"),
        _ => None,
    }
}

fn presets(provider: &str) -> Vec<ModelEntry> {
    let default = ai::default_model_for(provider);
    ai::presets_for(provider)
        .map(|preset| ModelEntry {
            id: preset.id.to_string(),
            label: preset.label.to_string(),
            default: default == Some(preset.id),
            discovered: false,
        })
        .collect()
}

/// The configured local model, when the settings assign it to this runtime.
pub(crate) fn configured_local_model(settings: &Value, provider: &str) -> Option<String> {
    let local = text(settings, "localModel").trim().to_string();
    let runtime = text(settings, "localProvider");
    let runtime = if runtime.is_empty() {
        text(settings, "localRuntime")
    } else {
        runtime
    };
    (runtime == provider && valid_model(&local)).then_some(local)
}

impl Catalog {
    /// `None` when the payload isn't a catalog (absent or older servers).
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let providers = value["providers"]
            .as_array()?
            .iter()
            .filter_map(|item| {
                let info = ai::provider_info(item["id"].as_str()?)?;
                let mut models = item["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|model| {
                        let id = model["id"].as_str()?.trim();
                        (!id.is_empty()).then(|| ModelEntry {
                            id: id.to_string(),
                            label: model["label"].as_str().unwrap_or(id).to_string(),
                            default: model["default"].as_bool().unwrap_or(false),
                            discovered: model["discovered"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect::<Vec<_>>();
                // A CLI that hasn't been probed yet reports no models.
                if models.is_empty() && info.kind != ProviderKind::Local {
                    models = presets(info.id);
                }
                Some(ProviderEntry {
                    id: info.id,
                    kind: info.kind,
                    configured: item["configured"].as_bool().unwrap_or(false),
                    selectable: item["selectable"].as_bool().unwrap_or(false),
                    models,
                })
            })
            .collect();
        Some(Self {
            default_provider: text(value, "defaultProvider"),
            default_model: text(value, "defaultModel"),
            providers,
        })
    }

    /// What can be known from `/api/v1/auth/settings` alone.
    pub(crate) fn fallback(settings: &Value, admin: bool) -> Self {
        let (default_provider, default_model) = configured_selection(settings);
        let providers = PROVIDERS
            .iter()
            .filter_map(|(id, _, _)| {
                let info = ai::provider_info(id)?;
                let selectable = provider_selectable(settings, info.id, admin);
                let models = if info.kind == ProviderKind::Local {
                    configured_local_model(settings, info.id)
                        .or_else(|| local_fallback_model(info.id).map(str::to_string))
                        .map(|model| ModelEntry {
                            label: model.clone(),
                            id: model,
                            default: true,
                            discovered: false,
                        })
                        .into_iter()
                        .collect()
                } else {
                    presets(info.id)
                };
                Some(ProviderEntry {
                    id: info.id,
                    kind: info.kind,
                    configured: selectable,
                    selectable,
                    models,
                })
            })
            .collect();
        Self {
            default_provider,
            default_model,
            providers,
        }
    }

    pub(crate) fn provider(&self, id: &str) -> Option<&ProviderEntry> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    pub(crate) fn selectable(&self, id: &str) -> bool {
        self.provider(id)
            .is_some_and(|provider| provider.selectable)
    }

    pub(crate) fn models(&self, id: &str) -> &[ModelEntry] {
        self.provider(id)
            .map_or(&[], |provider| provider.models.as_slice())
    }

    /// The model to preselect for a provider. Local runtimes prefer the model
    /// the operator configured, then what the server discovered; a cloud id is
    /// never invented for them. Empty means the operator has to type one.
    pub(crate) fn model_for(&self, settings: &Value, provider: &str) -> String {
        if self.default_provider == provider && valid_model(&self.default_model) {
            return self.default_model.clone();
        }
        let local =
            ai::provider_info(provider).is_some_and(|info| info.kind == ProviderKind::Local);
        if local {
            if let Some(model) = configured_local_model(settings, provider) {
                return model;
            }
        }
        let models = self.models(provider);
        models
            .iter()
            .find(|model| model.default)
            .or_else(|| models.first())
            .map(|model| model.id.clone())
            .or_else(|| {
                if local {
                    local_fallback_model(provider).map(str::to_string)
                } else {
                    ai::default_model_for(provider).map(str::to_string)
                }
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn live() -> Value {
        json!({
            "defaultProvider": "gemini",
            "defaultModel": "gemini-4-neon",
            "providers": [
                {"id":"gemini","label":"Google Gemini","kind":"cloud","configured":true,"source":"key",
                 "enabled":true,"selectable":true,
                 "models":[{"id":"gemini-4-neon","label":"Gemini 4 Neon","default":true}]},
                {"id":"anthropic-local","kind":"local","configured":true,"selectable":true,
                 "models":[{"id":"qwen3-coder","label":"qwen3-coder","discovered":true}]},
                {"id":"ollama","kind":"local","configured":true,"selectable":true,"models":[]},
                {"id":"claude-cli","kind":"cli","configured":false,"selectable":false,"models":[]},
                {"id":"future-provider","kind":"cloud","selectable":true,"models":[]}
            ]
        })
    }

    #[test]
    fn parses_known_providers_and_ignores_non_catalogs() {
        let catalog = Catalog::parse(&live()).unwrap();
        assert_eq!(catalog.providers.len(), 4);
        assert!(catalog.selectable("gemini"));
        assert!(!catalog.selectable("claude-cli"));
        assert!(!catalog.selectable("future-provider"));
        // An unprobed CLI still offers the canonical presets.
        assert!(catalog.models("claude-cli").iter().any(|m| m.id == "opus"));
        assert!(catalog.models("ollama").is_empty());
        assert!(Catalog::parse(&Value::Null).is_none());
        assert!(Catalog::parse(&json!({"message":"Not found"})).is_none());
    }

    #[test]
    fn local_defaults_come_from_configuration_then_discovery() {
        let catalog = Catalog::parse(&live()).unwrap();
        let none = json!({});
        assert_eq!(catalog.model_for(&none, "anthropic-local"), "qwen3-coder");
        assert_eq!(
            catalog.model_for(
                &json!({"localProvider":"anthropic-local","localModel":"mine"}),
                "anthropic-local"
            ),
            "mine"
        );
        assert_eq!(catalog.model_for(&none, "ollama"), "llama3.2:latest");
        assert_eq!(catalog.model_for(&none, "gemini"), "gemini-4-neon");
        assert_eq!(catalog.model_for(&none, "claude-cli"), "claude-sonnet-5-5");
    }

    #[test]
    fn format_model_option_includes_label_when_distinct() {
        let named = ModelEntry {
            id: "gemini-4-neon".into(),
            label: "Gemini 4 Neon".into(),
            default: true,
            discovered: false,
        };
        assert_eq!(format_model_option(&named), "Gemini 4 Neon · gemini-4-neon");
        let raw = ModelEntry {
            id: "qwen3-coder".into(),
            label: "qwen3-coder".into(),
            default: false,
            discovered: true,
        };
        assert_eq!(format_model_option(&raw), "qwen3-coder");
    }

    #[test]
    fn fallback_never_gives_anthropic_local_a_cloud_model() {
        let catalog = Catalog::fallback(
            &json!({"configuredAiProviders":["anthropic-local","openai","codex-cli"]}),
            true,
        );
        assert_eq!(catalog.model_for(&json!({}), "anthropic-local"), "");
        assert!(catalog.selectable("openai"));
        assert!(catalog.selectable("codex-cli"));
        assert!(!catalog.selectable("gemini"));
        assert_eq!(
            catalog.model_for(&json!({}), "openai"),
            af_models::ai_models::DEFAULT_OPENAI
        );
    }
}
