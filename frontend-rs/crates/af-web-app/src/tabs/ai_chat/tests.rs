use super::*;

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
fn failed_turn_rollback_preserves_identical_committed_history_and_other_threads() {
    let prior = json!({"role":"user","text":"same prompt","at":"2026-12-03T06:00:00.000Z"});
    let mut threads = vec![
        json!({"id":"origin","title":"Earlier title","messages":[prior.clone(),{"role":"assistant","text":"reply"}]}),
        json!({"id":"other","title":"Other","messages":[{"role":"user","text":"unrelated"}]}),
    ];
    let before = threads.clone();
    for _ in 0..3 {
        let pending = PendingTurn::append(
            &mut threads,
            "origin",
            "same prompt",
            "2026-12-03T07:00:00.000Z",
        )
        .unwrap();
        assert_eq!(threads[0]["messages"].as_array().unwrap().len(), 3);
        assert_eq!(threads[0]["messages"][2]["at"], "2026-12-03T07:00:00.000Z");
        pending.rollback(&mut threads);
        assert_eq!(threads, before);
    }
    // Repeating cleanup cannot remove an earlier identical committed message.
    let pending = PendingTurn::append(
        &mut threads,
        "origin",
        "same prompt",
        "2026-12-03T06:00:00.000Z",
    )
    .unwrap();
    pending.rollback(&mut threads);
    pending.rollback(&mut threads);
    assert_eq!(threads, before);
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
