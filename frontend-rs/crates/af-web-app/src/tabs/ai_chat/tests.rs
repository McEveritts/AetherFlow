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
fn first_failed_turn_restores_title_and_successful_turn_remains_committed() {
    let mut threads = vec![json!({"id":"origin","title":"New conversation","messages":[]})];
    let pending = PendingTurn::append(
        &mut threads,
        "origin",
        "first prompt",
        "2026-12-03T07:01:00.000Z",
    )
    .unwrap();
    assert_eq!(threads[0]["title"], "first prompt");
    assert_eq!(threads[0]["messages"][0]["at"], "2026-12-03T07:01:00.000Z");
    pending.rollback(&mut threads);
    assert_eq!(threads[0]["title"], "New conversation");
    assert_eq!(threads[0]["messages"], json!([]));
    let _committed = PendingTurn::append(
        &mut threads,
        "origin",
        "first prompt",
        "2026-12-03T07:02:00.000Z",
    )
    .unwrap();
    threads[0]["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"assistant","text":"ok","at":"2026-12-03T07:02:05.000Z","model":"gemini-4-argon","provider":"gemini"}));
    assert_eq!(threads[0]["messages"].as_array().unwrap().len(), 2);
    assert!(PendingTurn::append(
        &mut threads,
        "missing",
        "prompt",
        "2026-12-03T07:02:00.000Z"
    )
    .is_none());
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

#[test]
fn conversation_grouping_respects_local_calendar_days_and_search_filter() {
    use super::sidebar::{classify_date_group, group_threads, matches_search, DateGroup};

    // 2026-12-03T01:30:00Z = 2026-12-02 20:30 local in UTC-5.
    let now_ms = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T01:30:00Z").unwrap();
    let utc_minus_5 = -5 * 3_600_000i64;

    // 2026-12-03T00:15:00Z is 2026-12-02 19:15 local -> Today.
    assert_eq!(
        classify_date_group("2026-12-03T00:15:00Z", now_ms, utc_minus_5),
        DateGroup::Today
    );
    // 2026-12-02T04:59:00Z is 2026-12-01 23:59 local -> Yesterday.
    assert_eq!(
        classify_date_group("2026-12-02T04:59:00Z", now_ms, utc_minus_5),
        DateGroup::Yesterday
    );
    // 2026-11-28T12:00:00Z is 4 local days earlier -> Previous 7 days.
    assert_eq!(
        classify_date_group("2026-11-28T12:00:00Z", now_ms, utc_minus_5),
        DateGroup::Previous7Days
    );
    // 2026-11-25T12:00:00Z is 7 local days earlier -> Previous 7 days.
    assert_eq!(
        classify_date_group("2026-11-25T12:00:00Z", now_ms, utc_minus_5),
        DateGroup::Previous7Days
    );
    // 2026-11-24T12:00:00Z is 8 local days earlier -> Older.
    assert_eq!(
        classify_date_group("2026-11-24T12:00:00Z", now_ms, utc_minus_5),
        DateGroup::Older
    );
    // Clock skew in the future stays in Today; missing/unparseable falls into Older.
    assert_eq!(
        classify_date_group("2026-12-04T00:00:00Z", now_ms, utc_minus_5),
        DateGroup::Today
    );
    assert_eq!(
        classify_date_group("", now_ms, utc_minus_5),
        DateGroup::Older
    );

    let threads = vec![
        json!({"id":"t1","title":"Storage capacity check","createdAt":"2026-12-03T01:00:00Z","messages":[{"role":"user","text":"hi"}]}),
        json!({"id":"t2","title":"Jellyfin restart audit","createdAt":"2026-12-02T03:00:00Z","messages":[]}),
        json!({"id":"t3","title":"Storage quota planning","createdAt":"2026-11-28T12:00:00Z","messages":[{"role":"user","text":"a"},{"role":"assistant","text":"b"}]}),
        json!({"id":"t4","title":"Legacy backup triage","createdAt":"2026-11-10T12:00:00Z","messages":[]}),
    ];

    assert!(matches_search(&threads[0], ""));
    assert!(matches_search(&threads[0], "   "));
    assert!(matches_search(&threads[0], "CAPACITY"));
    assert!(!matches_search(&threads[0], "jellyfin"));

    let all = group_threads(&threads, "", now_ms, utc_minus_5);
    assert_eq!(all.len(), 4);
    assert_eq!(all[0].0, DateGroup::Today);
    assert_eq!(all[1].0, DateGroup::Yesterday);
    assert_eq!(all[2].0, DateGroup::Previous7Days);
    assert_eq!(all[3].0, DateGroup::Older);

    let filtered = group_threads(&threads, "storage", now_ms, utc_minus_5);
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].0, DateGroup::Today);
    assert_eq!(filtered[0].1[0].id, "t1");
    assert_eq!(filtered[0].1[0].title, "Storage capacity check");
    assert_eq!(filtered[0].1[0].message_count, 1);
    assert_eq!(filtered[1].0, DateGroup::Previous7Days);
    assert_eq!(filtered[1].1[0].id, "t3");
    assert_eq!(filtered[1].1[0].message_count, 2);

    assert!(group_threads(&threads, "no-such-thread", now_ms, utc_minus_5).is_empty());
}

#[test]
fn relative_time_covers_minutes_hours_yesterday_and_older_dates() {
    use super::sidebar::{
        classify_date_group_ms, classify_relative_time, classify_relative_time_ms, DateGroup,
        RelativeTime,
    };

    let now_ms = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T15:00:00Z").unwrap();

    assert_eq!(
        classify_relative_time("2026-12-03T14:59:30Z", now_ms, 0, "en"),
        Some(RelativeTime::JustNow)
    );
    assert_eq!(
        classify_relative_time("2026-12-03T14:42:00Z", now_ms, 0, "en"),
        Some(RelativeTime::MinutesAgo(18))
    );
    assert_eq!(
        classify_relative_time("2026-12-03T12:00:00Z", now_ms, 0, "en"),
        Some(RelativeTime::HoursAgo(3))
    );
    assert_eq!(
        classify_relative_time("2026-12-02T18:00:00Z", now_ms, 0, "en"),
        Some(RelativeTime::Yesterday)
    );
    assert_eq!(
        classify_relative_time("2026-11-28T18:26:00Z", now_ms, 0, "en"),
        Some(RelativeTime::Date("2026-11-28 18:26 UTC".into()))
    );
    assert_eq!(classify_relative_time("invalid", now_ms, 0, "en"), None);
    assert_eq!(classify_relative_time("   ", now_ms, 0, "en"), None);

    // Crossing midnight: 00:45 local vs 23:30 previous local day (75m ago) -> Yesterday;
    // 00:10 local vs 23:55 previous local day (15m ago) -> 15 min ago.
    let midnight_0045 =
        af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T05:45:00Z").unwrap();
    let utc_minus_5 = -5 * 3_600_000i64;
    assert_eq!(
        classify_relative_time("2026-12-03T04:30:00Z", midnight_0045, utc_minus_5, "en"),
        Some(RelativeTime::Yesterday)
    );
    let midnight_0010 =
        af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T05:10:00Z").unwrap();
    assert_eq!(
        classify_relative_time("2026-12-03T04:55:00Z", midnight_0010, utc_minus_5, "en"),
        Some(RelativeTime::MinutesAgo(15))
    );

    // 26h ago spanning two local calendar days (Dec 3 01:00 vs Dec 1 23:00) -> short date, not Yesterday.
    let dec3_0100 =
        af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T01:00:00Z").unwrap();
    assert_eq!(
        classify_relative_time("2026-12-01T23:00:00Z", dec3_0100, 0, "en"),
        Some(RelativeTime::Date("2026-12-01 23:00 UTC".into()))
    );

    // Small clock skew (<= 60s ahead) stays JustNow; > 60s in the future renders as a date.
    assert_eq!(
        classify_relative_time("2026-12-03T15:00:45Z", now_ms, 0, "en"),
        Some(RelativeTime::JustNow)
    );
    assert_eq!(
        classify_relative_time("2026-12-03T15:01:01Z", now_ms, 0, "en"),
        Some(RelativeTime::Date("2026-12-03 15:01 UTC".into()))
    );
    assert_eq!(
        classify_relative_time("2027-02-14T10:00:00Z", now_ms, 0, "en"),
        Some(RelativeTime::Date("2027-02-14 10:00 UTC".into()))
    );

    // Per-timestamp offsets prevent DST fall-back from shifting 00:30 EDT into Yesterday.
    let dst_ts = af_web_core::charts::parse_utc_timestamp_str_ms("2026-11-01T04:30:00Z").unwrap();
    let dst_now = af_web_core::charts::parse_utc_timestamp_str_ms("2026-11-01T15:00:00Z").unwrap();
    let edt = -4 * 3_600_000i64;
    let est = -5 * 3_600_000i64;
    assert_eq!(
        classify_date_group_ms(dst_ts, dst_now, edt, est),
        DateGroup::Today
    );
    assert_eq!(
        classify_relative_time_ms(dst_ts, dst_now, edt, est, "en"),
        Some(RelativeTime::HoursAgo(10))
    );
}

#[test]
fn provider_picker_roving_tabindex_keyboard_navigation_and_monograms() {
    use super::model_picker::{is_radio_tab_stop, next_radio_index, provider_monogram};
    use std::collections::HashSet;

    let ids = ["claude-cli", "gemini", "openai", "ollama"];
    // Checked radio is the sole tab stop.
    assert!(!is_radio_tab_stop(&ids, "gemini", "claude-cli"));
    assert!(is_radio_tab_stop(&ids, "gemini", "gemini"));
    assert!(!is_radio_tab_stop(&ids, "gemini", "openai"));
    // When nothing is checked, the first rendered radio is the sole tab stop.
    assert!(is_radio_tab_stop(&ids, "", "claude-cli"));
    assert!(!is_radio_tab_stop(&ids, "", "gemini"));

    assert_eq!(next_radio_index(0, 4, "ArrowDown"), Some(1));
    assert_eq!(next_radio_index(3, 4, "ArrowRight"), Some(0));
    assert_eq!(next_radio_index(0, 4, "ArrowUp"), Some(3));
    assert_eq!(next_radio_index(2, 4, "ArrowLeft"), Some(1));
    assert_eq!(next_radio_index(2, 4, "Home"), Some(0));
    assert_eq!(next_radio_index(1, 4, "End"), Some(3));
    assert_eq!(next_radio_index(1, 4, "Enter"), None);
    assert_eq!(next_radio_index(0, 0, "ArrowDown"), None);

    let mut seen = HashSet::new();
    for info in af_models::ai_models::PROVIDERS {
        let mono = provider_monogram(info.id).expect("known provider must have a monogram");
        assert!((1..=2).contains(&mono.len()), "monogram {mono:?}");
        assert!(seen.insert(mono), "duplicate monogram {mono:?}");
    }
    assert_eq!(provider_monogram("claude-cli"), Some("CC"));
    assert_eq!(provider_monogram("gemini"), Some("G"));
    assert_eq!(provider_monogram("openai"), Some("AI"));
    assert_eq!(provider_monogram("ollama"), Some("OL"));
    assert_eq!(provider_monogram("unknown-provider"), None);
}

#[test]
fn model_select_shows_the_custom_entry_for_unlisted_or_chosen_custom_ids() {
    use super::catalog::ModelEntry;
    use super::model_picker::shows_custom_model;

    let models = ["gemini-4-neon", "gemini-3.8-flash"].map(|id| ModelEntry {
        id: id.into(),
        label: id.into(),
        default: false,
        discovered: false,
    });
    // A listed id selects its own option, even with stray whitespace.
    assert!(!shows_custom_model(false, &models, "gemini-4-neon"));
    assert!(!shows_custom_model(false, &models, "  gemini-3.8-flash "));
    // An unlisted or empty id is shown in the custom field instead.
    assert!(shows_custom_model(false, &models, "gemini-4-argon"));
    assert!(shows_custom_model(false, &models, ""));
    // Choosing "Custom model ID" keeps the field open while a listed id is typed.
    assert!(shows_custom_model(true, &models, "gemini-4-neon"));
    // Without listed models there is no select; nothing is listed.
    assert!(shows_custom_model(false, &[], "anything"));
}

#[test]
fn coarse_clock_helper_prefers_fresher_timestamp_and_drives_rollover() {
    use super::sidebar::{
        classify_relative_time, effective_now_and_offset, group_threads, DateGroup, RelativeTime,
    };

    let t0 = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T04:55:00Z").unwrap();
    let t1 = t0 + 30_000.0;
    let t2 = t0 + 120_000.0;
    let utc_minus_5 = -5 * 3_600_000i64;

    // Between ticks (wall ahead of last tick), newly created timestamps stay "Just now".
    assert_eq!(
        effective_now_and_offset(t0, t1, utc_minus_5),
        (t1, utc_minus_5)
    );
    // Synthetic or monotonic tick ahead of wall clock keeps the tick value.
    assert_eq!(
        effective_now_and_offset(t2, t1, utc_minus_5),
        (t2, utc_minus_5)
    );
    // Non-finite fallback safety.
    assert_eq!(
        effective_now_and_offset(f64::NAN, t1, utc_minus_5),
        (t1, utc_minus_5)
    );
    assert_eq!(
        effective_now_and_offset(t0, f64::INFINITY, utc_minus_5),
        (t0, utc_minus_5)
    );
    assert_eq!(
        effective_now_and_offset(f64::NAN, f64::NAN, utc_minus_5),
        (0.0, utc_minus_5)
    );

    // A conversation started at 23:55 local (04:55Z in UTC-5) rolls from Today to Yesterday
    // as the coarse clock crosses local midnight (05:01Z -> 00:01 local), and its relative
    // time progresses from JustNow -> MinutesAgo(6) -> HoursAgo / Yesterday.
    let threads = vec![json!({
        "id": "midnight-thread",
        "title": "Late night triage",
        "createdAt": "2026-12-03T04:55:00Z",
        "messages": [{"role": "user", "text": "check"}]
    })];
    let before_midnight =
        af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T04:55:30Z").unwrap();
    let after_midnight =
        af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-03T05:01:00Z").unwrap();

    assert_eq!(
        group_threads(&threads, "", before_midnight, utc_minus_5)[0].0,
        DateGroup::Today
    );
    assert_eq!(
        classify_relative_time("2026-12-03T04:55:00Z", before_midnight, utc_minus_5, "en"),
        Some(RelativeTime::JustNow)
    );
    assert_eq!(
        group_threads(&threads, "", after_midnight, utc_minus_5)[0].0,
        DateGroup::Yesterday
    );
    assert_eq!(
        classify_relative_time("2026-12-03T04:55:00Z", after_midnight, utc_minus_5, "en"),
        Some(RelativeTime::MinutesAgo(6))
    );
}

#[test]
fn chip_model_resolver_unifies_catalog_presets_custom_ids_and_provider_fallback() {
    use super::message::resolve_model_display;

    let catalog = Catalog::parse(&json!({
        "defaultProvider": "gemini",
        "defaultModel": "gemini-4-argon",
        "providers": [{
            "id": "gemini",
            "kind": "cloud",
            "configured": true,
            "selectable": true,
            "models": [{"id": "gemini-4-argon", "label": "Gemini 4 Argon", "default": true}]
        }]
    }))
    .unwrap();

    assert_eq!(
        resolve_model_display(
            Some(&catalog),
            "gemini",
            "gemini-4-argon",
            Some("Google Gemini")
        ),
        Some("Gemini 4 Argon".into())
    );
    // Preset model absent from the live catalog still resolves to its preset label.
    assert_eq!(
        resolve_model_display(
            Some(&catalog),
            "gemini",
            "gemini-4-carbon",
            Some("Google Gemini")
        ),
        Some("Gemini 4 Carbon".into())
    );
    assert_eq!(
        resolve_model_display(
            Some(&catalog),
            "gemini",
            "gemini-custom",
            Some("Google Gemini")
        ),
        Some("gemini-custom".into())
    );
    assert_eq!(
        resolve_model_display(
            Some(&catalog),
            "anthropic-local",
            "",
            Some("Anthropic-compatible")
        ),
        Some("Anthropic-compatible".into())
    );
}

#[test]
fn message_count_hides_zero_and_splits_singular_from_plural() {
    use super::sidebar::{join_meta_parts, render_message_count};
    use crate::state::AppContext;
    use crate::tabs::l10n::{tt, tt_with};

    let owner = Owner::new();
    owner.with(|| {
        let context = AppContext::new();
        assert_eq!(render_message_count(context, 0), None);
        assert_eq!(
            render_message_count(context, 1),
            Some(tt(context, "AiChat.messageCountOne"))
        );
        assert_eq!(
            render_message_count(context, 2),
            Some(tt_with(
                context,
                "AiChat.messageCountOther",
                &[("count", "2")]
            ))
        );
        assert_ne!(
            render_message_count(context, 1),
            render_message_count(context, 2)
        );
    });

    assert_eq!(join_meta_parts(Some("Just now".into()), None), "Just now");
    assert_eq!(
        join_meta_parts(Some("18 min ago".into()), Some("2 messages".into())),
        "18 min ago · 2 messages"
    );
    assert_eq!(
        join_meta_parts(Some("2 messages".into()), Some("Started 18 min ago".into())),
        "2 messages · Started 18 min ago"
    );
    assert_eq!(join_meta_parts(None, Some("1 message".into())), "1 message");
    assert_eq!(join_meta_parts(None, None), "");
}

#[test]
fn model_chip_is_neutral_only_for_a_member_with_nothing_to_choose() {
    use super::model_picker::{chip_state, ChipState};

    // (admin, catalog_loaded, has_selectable, provider_chosen, needs_model)
    let cases = [
        // A member with no selectable provider can act on nothing.
        ((false, true, false, false, false), ChipState::Unavailable),
        // A member with providers who has not chosen one still needs a person.
        ((false, true, true, false, false), ChipState::Warn),
        ((false, true, true, true, true), ChipState::Warn),
        ((false, true, true, true, false), ChipState::Default),
        // Administrators can connect a provider, so theirs stays amber.
        ((true, true, false, false, false), ChipState::Warn),
        ((true, true, true, false, false), ChipState::Warn),
        ((true, true, true, true, false), ChipState::Default),
        // No claim before the catalog has loaded.
        ((false, false, false, false, false), ChipState::Warn),
    ];
    for ((admin, loaded, selectable, chosen, needs_model), expected) in cases {
        assert_eq!(
            chip_state(admin, loaded, selectable, chosen, needs_model),
            expected,
            "admin={admin} loaded={loaded} selectable={selectable} chosen={chosen} needs_model={needs_model}"
        );
    }
}
