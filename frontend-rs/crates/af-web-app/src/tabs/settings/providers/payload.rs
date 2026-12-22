//! The `test-ai` request for one provider, built from the values on the page.
use super::*;

fn endpoint_field(provider: &str) -> Option<&'static str> {
    match provider {
        PROVIDER_OLLAMA => Some("ollamaEndpoint"),
        PROVIDER_LM_STUDIO => Some("lmStudioEndpoint"),
        PROVIDER_ANTHROPIC_LOCAL => Some("anthropicEndpoint"),
        _ => None,
    }
}

/// The model a local runtime is tested with: the default model when this runtime
/// is the default provider, else the local model unless it belongs to another
/// runtime. `None` lets the server choose.
fn local_test_model(provider: &str, value: &Value) -> Option<String> {
    let default = text(value, "aiModel").trim().to_string();
    if text(value, "aiProvider") == provider && crate::tabs::ai_chat::valid_model(&default) {
        return Some(default);
    }
    let local = text(value, "localModel").trim().to_string();
    let runtime = text(value, "localProvider");
    ((runtime.is_empty() || runtime == provider) && !local.is_empty()).then_some(local)
}

fn cli_enabled_draft_key(provider: &str) -> &'static str {
    match provider {
        PROVIDER_CLAUDE_CLI => "claude_cli_enabled",
        PROVIDER_CODEX_CLI => "codex_cli_enabled",
        _ => "gemini_acp_enabled",
    }
}

/// `POST /api/v1/admin/settings/test-ai` takes snake_case fields. Masked `****`
/// keys tell the server to use the stored key.
pub(super) fn build_test_ai_payload(provider: &str, value: &Value) -> Value {
    let mut payload = json!({ "provider": provider });
    let default_model = text(value, "aiModel").trim().to_string();
    let matching_default = (crate::tabs::ai_chat::valid_model(&default_model)
        && model_matches_provider(provider, &default_model))
    .then_some(default_model);
    match provider_info(provider).map(|info| info.kind) {
        Some(ProviderKind::Local) => {
            if let Some(field) = endpoint_field(provider) {
                let endpoint = value[field].clone();
                payload["endpoint"] = endpoint.clone();
                let specific = match provider {
                    PROVIDER_OLLAMA => "ollama_endpoint",
                    PROVIDER_LM_STUDIO => "lm_studio_endpoint",
                    _ => "anthropic_endpoint",
                };
                payload[specific] = endpoint;
            }
            if provider == PROVIDER_ANTHROPIC_LOCAL {
                payload["anthropic_api_key"] = value["anthropicApiKey"].clone();
            }
            payload["local_provider"] = json!(provider);
            if let Some(model) = local_test_model(provider, value) {
                payload["model"] = json!(model);
            }
        }
        Some(ProviderKind::Cli) => {
            if let Some(field) = cli_enabled_field(provider) {
                // The server reads the draft switch under the settings key's
                // snake_case name, for example `claude_cli_enabled`.
                payload[cli_enabled_draft_key(provider)] =
                    json!(value[field].as_bool().unwrap_or(false));
            }
            if provider == PROVIDER_GEMINI_ACP {
                let agent = text(value, "geminiAcpAgent");
                payload["gemini_acp_agent"] = json!(if agent.is_empty() {
                    "gemini"
                } else {
                    agent.as_str()
                });
            }
            if let Some(model) = matching_default {
                payload["model"] = json!(model);
            }
        }
        Some(ProviderKind::Cloud) | None => {
            let key = match provider {
                PROVIDER_OPENAI => ("openai_api_key", "openaiApiKey"),
                PROVIDER_ANTHROPIC => ("anthropic_api_key", "anthropicApiKey"),
                _ => ("gemini_api_key", "geminiApiKey"),
            };
            payload[key.0] = value[key.1].clone();
            if provider == PROVIDER_ANTHROPIC {
                payload["anthropic_endpoint"] = value["anthropicEndpoint"].clone();
            }
            if let Some(model) = matching_default {
                payload["model"] = json!(model);
            }
        }
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_models::ai_models::{DEFAULT_CLAUDE, DEFAULT_GEMINI, DEFAULT_OPENAI};

    fn base_settings(ai_model: &str) -> Value {
        json!({
            "aiModel": ai_model,
            "localModel": "qwen2.5-coder:7b",
            "geminiApiKey": "gem-key",
            "openaiApiKey": "oai-key",
            "anthropicApiKey": "ant-key",
            "ollamaEndpoint": "http://127.0.0.1:11434",
            "lmStudioEndpoint": "http://127.0.0.1:1234",
            "anthropicEndpoint": "https://api.anthropic.com",
        })
    }

    #[test]
    fn cloud_tests_send_only_their_key_and_a_matching_model() {
        for matching in [DEFAULT_OPENAI, "gpt-4o", "o3", "o3-mini", "o4", "o4-mini"] {
            let payload = build_test_ai_payload("openai", &base_settings(matching));
            assert_eq!(payload["provider"], "openai");
            assert_eq!(payload["model"], matching);
            assert_eq!(payload["openai_api_key"], "oai-key");
            assert!(payload.get("gemini_api_key").is_none());
            assert!(payload.get("anthropic_endpoint").is_none());
        }
        for mismatched in [
            DEFAULT_GEMINI,
            DEFAULT_CLAUDE,
            "llama3.2:latest",
            "o300",
            "",
        ] {
            let payload = build_test_ai_payload("openai", &base_settings(mismatched));
            assert!(payload.get("model").is_none(), "{mismatched:?}");
        }

        let anthropic = build_test_ai_payload("anthropic", &base_settings(DEFAULT_CLAUDE));
        assert_eq!(anthropic["model"], DEFAULT_CLAUDE);
        assert_eq!(anthropic["anthropic_api_key"], "ant-key");
        assert_eq!(anthropic["anthropic_endpoint"], "https://api.anthropic.com");
        for mismatched in [DEFAULT_GEMINI, DEFAULT_OPENAI, "o3", "opus", ""] {
            let payload = build_test_ai_payload("anthropic", &base_settings(mismatched));
            assert!(payload.get("model").is_none(), "{mismatched:?}");
        }

        let gemini = build_test_ai_payload("gemini", &base_settings(DEFAULT_GEMINI));
        assert_eq!(gemini["model"], DEFAULT_GEMINI);
        assert_eq!(gemini["gemini_api_key"], "gem-key");
        for mismatched in [DEFAULT_OPENAI, "o4-mini", DEFAULT_CLAUDE, ""] {
            let payload = build_test_ai_payload("gemini", &base_settings(mismatched));
            assert!(payload.get("model").is_none(), "{mismatched:?}");
        }
    }
}
