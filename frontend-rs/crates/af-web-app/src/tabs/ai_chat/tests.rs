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
