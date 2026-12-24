use super::*;
use af_web_core::api::invalid_response;

#[test]
fn channel_targets_come_only_from_readable_config_never_from_a_mask() {
    // The server's real shape: secrets replaced by `SECRET_MASK`, chat id kept.
    let telegram = channel(json!({
        "type": "telegram",
        "config": { "chat_id": "44719876912", "bot_token": "••••••••" }
    }));
    assert_eq!(channel_target(&telegram).as_deref(), Some("4471…912"));
    for fields in [
        json!({"type":"discord","config":{"webhook_url":"••••••••"}}),
        json!({"type":"gotify","config":{"webhook_url":"••••••••","token":"••••••••"}}),
        json!({"type":"webhook","config":{"url":"••••••••","service":"ntfy"}}),
        json!({"type":"telegram","config":{"chat_id":"••••••••"}}),
        json!({"type":"telegram","config":{"chat_id":"  "}}),
        json!({"type":"discord","config":{}}),
    ] {
        assert_eq!(channel_target(&channel(fields.clone())), None, "{fields}");
    }
}

fn channel(mut fields: Value) -> NotificationChannel {
    fields["id"] = json!(1);
    serde_json::from_value(fields).expect("a channel decodes")
}

fn rule_form() -> RuleForm {
    RuleForm {
        name: " Disk ".into(),
        condition_type: "disk_usage".into(),
        condition_value: " 90 ".into(),
        level: " ".into(),
        enabled: Some(false),
    }
}

#[test]
fn rule_requests_keep_the_bodies_the_dashboard_always_sent() {
    let form = rule_form();
    assert_eq!(
        json!(form.create_request()),
        json!({"name": " Disk ", "condition_type": "disk_usage", "condition_value": " 90 ", "level": " "})
    );
    assert_eq!(
        json!(form.update_request()),
        json!({
            "name": " Disk ",
            "condition_type": "disk_usage",
            "condition_value": " 90 ",
            "level": " ",
            "enabled": false,
        })
    );
    assert_eq!(json!(rule_toggle_request(true)), json!({"enabled": true}));
}

#[test]
fn an_unknown_switch_state_is_neither_shown_nor_saved_as_off() {
    let stored: NotificationRule =
        serde_json::from_value(json!({"id": 4, "name": "Disk", "condition_type": "disk_usage"}))
            .unwrap();
    let form = RuleForm::from_draft(&RuleForm::from_rule(&stored).to_draft());
    assert_eq!(form.enabled, None);
    assert_eq!(json!(form.update_request()).get("enabled"), None);
}

#[test]
fn a_created_rule_becomes_the_draft_the_server_stored() {
    let created = rule_form().as_created();
    assert_eq!(
        created,
        RuleForm {
            name: "Disk".into(),
            condition_type: "disk_usage".into(),
            condition_value: "90".into(),
            level: "warning".into(),
            enabled: Some(true),
        }
    );
    assert_eq!(RuleForm::from_draft(&created.to_draft()), created);
}

#[test]
fn rule_validation_needs_a_name_and_a_percentage() {
    assert!(rule_form().validate().is_ok());
    for (field, value) in [
        ("name", " "),
        ("condition_value", ""),
        ("condition_value", "0"),
        ("condition_value", "101"),
        ("condition_value", "NaN"),
    ] {
        let mut draft = rule_form().to_draft();
        draft[field] = json!(value);
        assert!(
            RuleForm::from_draft(&draft).validate().is_err(),
            "{field}={value}"
        );
    }
    let mut service = rule_form().to_draft();
    service["condition_type"] = json!("service_down");
    service["condition_value"] = json!("sonarr");
    assert!(RuleForm::from_draft(&service).validate().is_ok());
}

#[test]
fn a_test_with_an_unreadable_answer_is_neither_delivered_nor_failed() {
    let ack = |message: &str| Ok(NotificationAck::new(message));
    assert_eq!(test_outcome(ack("Sent")), ("delivered", "Sent".into()));
    assert_eq!(
        test_outcome(ack("")),
        ("delivered", "Test delivered".into())
    );
    assert_eq!(
        test_outcome(Err(invalid_response("why"))),
        ("unknown", "Invalid API response: why".into())
    );
    let failed = ApiError {
        status: 502,
        message: "why".into(),
        code: None,
    };
    assert_eq!(test_outcome(Err(failed)), ("failed", "why".into()));
}
