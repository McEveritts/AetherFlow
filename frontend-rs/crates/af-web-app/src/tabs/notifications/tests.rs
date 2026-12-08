use super::*;

#[test]
fn channel_save_keeps_intervening_edits_and_the_dialog_open() {
    let mut draft = FormDraft::new(channel_form());
    draft.edit("name", json!("Operations")).unwrap();
    draft
        .edit("webhook_url", json!("https://example.com/hook"))
        .unwrap();
    let sent = draft.value().unwrap();
    draft.edit("name", json!("Operations alerts")).unwrap();
    draft.acknowledge_saved(&sent, channel_form()).unwrap();
    let has_newer_edits = draft.is_dirty();
    assert!(has_newer_edits);
    assert_eq!(draft.value().unwrap()["name"], "Operations alerts");
    assert_eq!(draft.value().unwrap()["webhook_url"], "");
}

#[test]
fn created_rule_acknowledges_normalized_values_and_keeps_newer_edits() {
    let mut draft = FormDraft::new(rule_form());
    for (field, value) in [
        ("name", json!("  CPU saturation  ")),
        ("condition_type", json!("cpu_usage")),
        ("condition_value", json!(" 75 ")),
        ("level", json!(" ")),
        ("enabled", json!(false)),
    ] {
        draft.edit(field, value).unwrap();
    }
    let sent = draft.value().unwrap();
    draft.edit("condition_value", json!("90")).unwrap();
    let (id, baseline) = saved_rule(None, &sent, &json!({"id":42})).unwrap();
    assert_eq!(id, 42);
    assert_eq!(baseline["name"], "CPU saturation");
    assert_eq!(baseline["condition_value"], "75");
    assert_eq!(baseline["level"], "warning");
    assert_eq!(baseline["enabled"], true);
    draft.acknowledge_saved(&sent, baseline).unwrap();
    assert_eq!(draft.value().unwrap()["condition_value"], "90");
    assert_eq!(draft.value().unwrap()["name"], "CPU saturation");
    assert!(draft.is_dirty());
    draft.reset();
    assert_eq!(draft.value().unwrap()["condition_value"], "75");
    assert!(!draft.is_dirty());
}

#[test]
fn threshold_alerts_reject_invalid_or_nonfinite_percentages() {
    let mut rule = rule_form();
    rule["name"] = json!("CPU saturation");
    rule["condition_type"] = json!("cpu_usage");
    for threshold in ["0", "-1", "100.1", "NaN", "inf", ""] {
        rule["condition_value"] = json!(threshold);
        assert!(validate_rule(&rule).is_err(), "{threshold}");
    }
    for threshold in ["0.1", "75", "100", " 90 "] {
        rule["condition_value"] = json!(threshold);
        assert_eq!(validate_rule(&rule), Ok(()));
    }
}

#[test]
fn channel_targets_come_only_from_readable_config_never_from_a_mask() {
    // The server's real shape: secrets replaced by `SECRET_MASK`, chat id kept.
    let telegram = json!({
        "type": "telegram",
        "config": { "chat_id": "44719876912", "bot_token": "••••••••" }
    });
    assert_eq!(channel_target(&telegram).as_deref(), Some("4471…912"));
    for channel in [
        json!({"type":"discord","config":{"webhook_url":"••••••••"}}),
        json!({"type":"gotify","config":{"webhook_url":"••••••••","token":"••••••••"}}),
        json!({"type":"webhook","config":{"url":"••••••••","service":"ntfy"}}),
        json!({"type":"telegram","config":{"chat_id":"••••••••"}}),
        json!({"type":"telegram","config":{"chat_id":"  "}}),
        json!({"type":"discord","config":{}}),
    ] {
        assert_eq!(channel_target(&channel), None, "{channel}");
    }
}
