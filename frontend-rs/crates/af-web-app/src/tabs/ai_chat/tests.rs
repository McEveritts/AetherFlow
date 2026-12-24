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

#[test]
fn chat_history_sends_only_what_the_server_reads() {
    let stored = [
        json!({"role":"user","text":"Why is Plex slow?","at":"2026-12-03T06:00:00.000Z"}),
        json!({
            "role":"assistant", "text":"It is transcoding.", "at":"2026-12-03T06:00:02.000Z",
            "model":"qwen3:14b", "provider":"ollama", "payload":{"type":"restart_service"},
        }),
    ];
    assert_eq!(
        json!(chat_history(&stored)),
        json!([
            {"role":"user","text":"Why is Plex slow?"},
            {"role":"assistant","text":"It is transcoding."},
        ])
    );
}

#[test]
fn an_answer_is_stored_with_its_proposal() {
    let reply: AiChatReply = serde_json::from_value(json!({
        "reply": "Restarting Plex would help.",
        "proposed_action": {
            "type": "restart_service", "action_id": 41, "title": "Restart plex",
            "description": "", "danger_level": "warn", "impact": "",
        },
    }))
    .unwrap();
    let turn = assistant_turn(&reply, "2026-12-03T06:00:02.000Z", "qwen3:14b", "ollama");
    assert_eq!(turn["text"], "Restarting Plex would help.");
    assert_eq!(turn["payload"]["action_id"], 41);

    let plain = AiChatReply {
        reply: " ".into(),
        proposed_action: None,
    };
    let turn = assistant_turn(&plain, "", "qwen3:14b", "ollama");
    assert_eq!(turn["text"], "The provider returned no response text.");
    assert!(turn["payload"].is_null());
}

#[test]
fn proposal_facts_leave_out_what_the_server_did_not_send() {
    use super::message::{proposal_facts, FactValue, RiskLevel};
    use af_models::api_assistant::ProposedAction;

    let facts = proposal_facts(&ProposedAction {
        action_type: "restart_service".into(),
        action_id: 41,
        title: "Restart plex".into(),
        danger_level: "critical".into(),
        ..Default::default()
    });
    assert_eq!(
        facts.iter().map(|fact| fact.label_key).collect::<Vec<_>>(),
        ["Action", "AiChat.factRisk", "AiChat.factPendingAction"]
    );
    assert_eq!(facts[1].value, FactValue::Risk(RiskLevel::Critical));
    assert_eq!(facts[2].value, FactValue::Text("#41".into()));
    // Zero means the server sent no inbox record id.
    assert!(proposal_facts(&ProposedAction::default()).is_empty());
}

#[test]
fn a_catalog_skips_unknown_providers_and_names_unlabelled_models() {
    let catalog: AiCatalog = serde_json::from_value(json!({
        "defaultProvider": "ollama",
        "defaultModel": "qwen3:14b",
        "providers": [
            {"id": "ollama", "kind": "local", "selectable": true,
             "models": [{"id": "qwen3:14b", "default": true, "discovered": true}, {"id": " "}]},
            {"id": "claude-cli", "kind": "cli", "selectable": false, "models": []},
            {"id": "from-a-newer-server", "kind": "quantum", "selectable": true},
        ],
    }))
    .unwrap();
    let catalog = Catalog::from_api(&catalog);
    assert_eq!(
        catalog
            .providers
            .iter()
            .map(|provider| (provider.id, provider.selectable))
            .collect::<Vec<_>>(),
        [("ollama", true), ("claude-cli", false)]
    );
    assert_eq!(catalog.models("ollama").len(), 1);
    assert_eq!(catalog.models("ollama")[0].label, "qwen3:14b");
    // A CLI that hasn't been probed offers its presets.
    assert!(!catalog.models("claude-cli").is_empty());
}

#[test]
fn a_snapshot_without_a_sample_is_not_an_idle_server() {
    let empty = metrics_snapshot(&SystemMetrics::default(), json!([]));
    assert_eq!(empty, json!({"telemetry": null, "service_health": []}));

    let sample = SystemMetrics {
        cpu_usage: 12.5,
        ..Default::default()
    };
    let snapshot = metrics_snapshot(&sample, json!([{"name": "plex"}]));
    assert_eq!(snapshot["cpu_usage"], 12.5);
    assert_eq!(snapshot["service_health"][0]["name"], "plex");
}
