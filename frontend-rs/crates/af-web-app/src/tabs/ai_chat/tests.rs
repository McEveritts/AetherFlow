use super::*;
use af_models::ai_models::{DEFAULT_CLAUDE, DEFAULT_GEMINI, DEFAULT_OPENAI};

#[test]
fn chat_selection_uses_configuration_for_admins_and_permissions_for_members() {
    let admin = json!({"configuredAiProviders": ["gemini", "openai", "ollama"]});
    let member = json!({"permittedAiProviders": ["ollama", "lm-studio", "anthropic-local"]});
    assert!(provider_selectable(&admin, "gemini", true));
    assert!(!provider_selectable(&admin, "lm-studio", true));
    assert!(provider_selectable(&member, "lm-studio", false));
    assert!(!provider_selectable(&member, "gemini", false));
    assert!(!provider_selectable(&Value::Null, "gemini", false));
    assert!(!provider_selectable(&admin, "unknown", true));
    assert_eq!(member_chat_help(&member), "AiChat.memberLocal");
    for provider in ["gemini", "openai", "anthropic"] {
        assert_eq!(
            member_chat_help(&json!({"permittedAiProviders": [provider]})),
            "AiChat.memberCloud"
        );
    }
}

#[test]
fn older_peers_keep_usable_local_runtimes_and_redacted_member_chat() {
    let settings = json!({
        "aiModel": "gemini-4-neon", "geminiApiKey": "****", "openaiApiKey": " ",
        "anthropicEndpoint": "https://api.anthropic.com/", "localProvider": "ollama",
    });
    for id in ["gemini", "ollama"] {
        assert!(provider_selectable(&settings, id, true));
    }
    for id in ["openai", "lm-studio", "anthropic-local", "anthropic"] {
        assert!(!provider_selectable(&settings, id, true));
    }
    assert!(provider_selectable(
        &json!({"aiModel": "lm-studio:qwen3"}),
        "lm-studio",
        true
    ));
    assert!(provider_selectable(
        &json!({"aiModel": "gemini-4-neon"}),
        "gemini",
        false
    ));
    assert_eq!(member_chat_help(&settings), "AiChat.memberChat");
}

#[test]
fn failed_turn_rollback_preserves_identical_committed_history_and_other_threads() {
    let prior = json!({"role":"user","text":"same prompt"});
    let mut threads = vec![
        json!({"id":"origin","title":"Earlier title","messages":[prior.clone(),{"role":"assistant","text":"reply"}]}),
        json!({"id":"other","title":"Other","messages":[{"role":"user","text":"unrelated"}]}),
    ];
    let before = threads.clone();
    for _ in 0..3 {
        let pending = PendingTurn::append(&mut threads, "origin", "same prompt").unwrap();
        assert_eq!(threads[0]["messages"].as_array().unwrap().len(), 3);
        pending.rollback(&mut threads);
        assert_eq!(threads, before);
    }
    // Repeating cleanup cannot remove an earlier identical committed message.
    let pending = PendingTurn::append(&mut threads, "origin", "same prompt").unwrap();
    pending.rollback(&mut threads);
    pending.rollback(&mut threads);
    assert_eq!(threads, before);
}

#[test]
fn first_failed_turn_restores_title_and_successful_turn_remains_committed() {
    let mut threads = vec![json!({"id":"origin","title":"New conversation","messages":[]})];
    let pending = PendingTurn::append(&mut threads, "origin", "first prompt").unwrap();
    assert_eq!(threads[0]["title"], "first prompt");
    pending.rollback(&mut threads);
    assert_eq!(threads[0]["title"], "New conversation");
    assert_eq!(threads[0]["messages"], json!([]));
    let _committed = PendingTurn::append(&mut threads, "origin", "first prompt").unwrap();
    threads[0]["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"assistant","text":"ok"}));
    assert_eq!(threads[0]["messages"].as_array().unwrap().len(), 2);
    assert!(PendingTurn::append(&mut threads, "missing", "prompt").is_none());
}

#[test]
fn endpoint_selection_requires_admin_role_for_attached_telemetry() {
    for attach in [false, true] {
        assert_eq!(
            resolve_ai_chat_endpoint(attach, false),
            ("/api/v1/auth/ai/chat", false)
        );
    }
    assert_eq!(
        resolve_ai_chat_endpoint(true, true),
        ("/api/v1/auth/ai/support", true)
    );
    assert_eq!(
        resolve_ai_chat_endpoint(false, true),
        ("/api/v1/auth/ai/chat", false)
    );
}

#[test]
fn provider_selection_respects_explicit_local_and_cloud_models() {
    assert_eq!(
        configured_selection(&json!({"aiModel":"ollama:qwen3:8b"})),
        ("ollama".into(), "qwen3:8b".into())
    );
    assert_eq!(
        configured_selection(
            &json!({"aiModel":"lm-studio:legacy","localModel":"qwen2.5-coder-7b-instruct"})
        ),
        ("lm-studio".into(), "qwen2.5-coder-7b-instruct".into())
    );
    assert_eq!(
        configured_selection(
            &json!({"aiModel":"gpt-6.1-sol","localProvider":"ollama","localModel":"local"})
        ),
        ("openai".into(), "gpt-6.1-sol".into())
    );
    for (model, expected_provider) in [
        ("gemini-4-neon", "gemini"),
        ("gemini-4-carbon", "gemini"),
        ("gemini-4-hydrogen", "gemini"),
        ("gemini-3.8-flash", "gemini"),
        ("gemini-3.5-flash-lite", "gemini"),
        ("gemini-4-argon", "gemini"),
        ("gpt-6.2-sol", "openai"),
        ("gpt-6.2-astra", "openai"),
        ("gpt-6.1-terra", "openai"),
        ("gpt-6-luna", "openai"),
        ("chat-latest", "openai"),
        ("claude-sonnet-5-5", "anthropic"),
        ("claude-opus-5-5", "anthropic"),
        ("claude-fable-5-2", "anthropic"),
        ("claude-haiku-5-5", "anthropic"),
        ("gemini-3.1-pro-preview", "gemini"),
        ("gemini-3-flash-preview", "gemini"),
        ("gemini-3.1-flash-lite-preview", "gemini"),
        ("gemini-2.5-pro", "gemini"),
        ("gemini-2.5-flash", "gemini"),
        ("gemini-2.0-flash", "gemini"),
        ("gpt-4o", "openai"),
        ("gpt-4o-mini", "openai"),
        ("o1-mini", "openai"),
        ("o3", "openai"),
        ("o4-mini", "openai"),
        ("claude-opus-5-6", "anthropic"),
        ("claude-sonnet-4-5", "anthropic"),
        ("claude-opus-4-6", "anthropic"),
    ] {
        assert_eq!(
            configured_selection(
                &json!({"aiModel": model, "localProvider": "ollama", "localModel": "qwen3:8b"})
            ),
            (expected_provider.into(), model.into()),
            "model={model}"
        );
    }
    assert!(!valid_model(" local-test "));
    assert!(valid_model("llama3.2:latest"));
    for rejected in ["", "claude-cli", "CODEX-CLI", "gemini-acp", "two words"] {
        assert!(!valid_model(rejected), "{rejected:?}");
    }
}

#[test]
fn an_explicit_default_provider_wins_and_local_defaults_are_never_cloud_ids() {
    assert_eq!(
        configured_selection(&json!({"aiProvider":"claude-cli","aiModel":"opus"})),
        ("claude-cli".into(), "opus".into())
    );
    assert_eq!(
        configured_selection(&json!({"aiProvider":"codex-cli","aiModel":DEFAULT_GEMINI})),
        ("codex-cli".into(), DEFAULT_OPENAI.into())
    );
    assert_eq!(
        configured_selection(&json!({"aiProvider":"anthropic-local","aiModel":"anthropic-local"})),
        ("anthropic-local".into(), "".into())
    );
    assert_eq!(default_model(&json!({}), "anthropic-local"), "");
    assert_eq!(
        default_model(
            &json!({"localProvider":"anthropic-local","localModel":"served"}),
            "anthropic-local"
        ),
        "served"
    );
    assert_eq!(default_model(&json!({}), "claude-cli"), DEFAULT_CLAUDE);
    assert_eq!(default_model(&json!({}), "ollama"), "llama3.2:latest");
}

#[test]
fn deep_link_targets_cover_every_catalog_provider() {
    let ids = PROVIDERS.map(|(id, _, _)| id);
    assert_eq!(ids.len(), af_models::ai_models::PROVIDERS.len());
    for info in af_models::ai_models::PROVIDERS {
        assert!(ids.contains(&info.id), "{}", info.id);
    }
}

#[test]
fn cli_providers_need_a_server_that_reports_them() {
    assert!(!provider_selectable(&json!({}), "claude-cli", true));
    assert!(!provider_selectable(&json!({}), "claude-cli", false));
    let admin = json!({"configuredAiProviders":["codex-cli"]});
    assert!(provider_selectable(&admin, "codex-cli", true));
    assert_eq!(
        member_chat_help(&json!({"permittedAiProviders":["ollama","claude-cli"]})),
        "AiChat.memberCloud"
    );
}

#[test]
fn attached_service_health_excludes_credentials_and_private_configuration() {
    let source = json!({"jellyfin":{"status":"running","api_key":"secret","credentials":{"password":"secret"},"config":{"token":"secret"},"version":"1.0","degraded_components":["scanner"]}});
    let health = service_health(&source);
    assert_eq!(health[0]["name"], "jellyfin");
    assert_eq!(health[0]["status"], "running");
    assert_eq!(health[0]["degraded_components"][0], "scanner");
    for field in ["api_key", "credentials", "config"] {
        assert!(health[0].get(field).is_none());
    }
    let array = service_health(&json!([{"id":"plex","health":"healthy","token":"secret"}]));
    assert_eq!(array[0]["id"], "plex");
    assert!(array[0].get("token").is_none());
    assert_eq!(service_health(&Value::Null), json!([]));
}
