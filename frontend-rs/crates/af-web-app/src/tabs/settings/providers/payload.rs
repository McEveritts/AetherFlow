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

fn draft_string(value: &Value, field: &str) -> Option<String> {
    value[field].as_str().map(str::to_string)
}

/// Masked `****` keys tell the server to use the stored key.
pub(super) fn build_test_ai_request(provider: &str, value: &Value) -> TestAiConnectionRequest {
    let default_model = text(value, "aiModel").trim().to_string();
    let matching_default = (crate::tabs::ai_chat::valid_model(&default_model)
        && model_matches_provider(provider, &default_model))
    .then_some(default_model);
    let mut request = TestAiConnectionRequest {
        provider: Some(provider.into()),
        ..Default::default()
    };
    match provider_info(provider).map(|info| info.kind) {
        Some(ProviderKind::Local) => {
            request.local_provider = Some(provider.into());
            request.model = local_test_model(provider, value);
            request.endpoint =
                endpoint_field(provider).and_then(|field| draft_string(value, field));
            let endpoint = request.endpoint.clone();
            match provider {
                PROVIDER_OLLAMA => request.ollama_endpoint = endpoint,
                PROVIDER_LM_STUDIO => request.lm_studio_endpoint = endpoint,
                _ => {
                    request.anthropic_endpoint = endpoint;
                    request.anthropic_api_key = draft_string(value, "anthropicApiKey");
                }
            }
        }
        Some(ProviderKind::Cli) => {
            request.model = matching_default;
            let enabled =
                cli_enabled_field(provider).map(|field| value[field].as_bool().unwrap_or(false));
            match provider {
                PROVIDER_CLAUDE_CLI => request.claude_cli_enabled = enabled,
                PROVIDER_CODEX_CLI => request.codex_cli_enabled = enabled,
                _ => {
                    request.gemini_acp_enabled = enabled;
                    request.gemini_acp_agent = draft_string(value, "geminiAcpAgent")
                        .filter(|agent| !agent.is_empty())
                        .or_else(|| Some("gemini".into()));
                }
            }
        }
        Some(ProviderKind::Cloud) | None => {
            request.model = matching_default;
            match provider {
                PROVIDER_OPENAI => request.openai_api_key = draft_string(value, "openaiApiKey"),
                PROVIDER_ANTHROPIC => {
                    request.anthropic_api_key = draft_string(value, "anthropicApiKey");
                    request.anthropic_endpoint = draft_string(value, "anthropicEndpoint");
                }
                _ => request.gemini_api_key = draft_string(value, "geminiApiKey"),
            }
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body as it is sent.
    fn build_test_ai_payload(provider: &str, value: &Value) -> Value {
        json!(build_test_ai_request(provider, value))
    }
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

    #[test]
    fn local_and_cli_tests_send_the_bodies_they_always_sent() {
        let mut settings = base_settings(DEFAULT_GEMINI);
        settings["localProvider"] = json!("ollama");
        assert_eq!(
            build_test_ai_payload("ollama", &settings),
            json!({
                "provider": "ollama",
                "local_provider": "ollama",
                "model": "qwen2.5-coder:7b",
                "endpoint": "http://127.0.0.1:11434",
                "ollama_endpoint": "http://127.0.0.1:11434",
            })
        );
        assert_eq!(
            build_test_ai_payload("anthropic-local", &settings),
            json!({
                "provider": "anthropic-local",
                "local_provider": "anthropic-local",
                "endpoint": "https://api.anthropic.com",
                "anthropic_endpoint": "https://api.anthropic.com",
                "anthropic_api_key": "ant-key",
            })
        );
        assert_eq!(
            build_test_ai_payload("gemini-acp", &settings),
            json!({
                "provider": "gemini-acp",
                "model": DEFAULT_GEMINI,
                "gemini_acp_enabled": false,
                "gemini_acp_agent": "gemini",
            })
        );
        settings["claudeCliEnabled"] = json!(true);
        assert_eq!(
            build_test_ai_payload("claude-cli", &settings),
            json!({"provider": "claude-cli", "claude_cli_enabled": true})
        );
    }
}
