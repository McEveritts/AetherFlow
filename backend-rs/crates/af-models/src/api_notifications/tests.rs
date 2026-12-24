use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

/// The type must write exactly the JSON the handlers wrote before it existed,
/// and read it back unchanged.
#[track_caller]
fn assert_wire<T>(value: T, before: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
{
    assert_eq!(serde_json::to_value(&value).unwrap(), before);
    assert_eq!(serde_json::from_value::<T>(before).unwrap(), value);
}

fn pending() -> PendingAction {
    PendingAction {
        id: 7,
        classification: "warn".into(),
        source: "FlowAI".into(),
        action: "restart_service:plex:systemd".into(),
        reason: "Plex is not responding".into(),
        status: "pending".into(),
        created_at: "2026-12-24 08:00:00".into(),
        resolved_at: None,
        resolved_by: None,
        execution_log: None,
        job_unit: None,
        extra: BTreeMap::new(),
    }
}

fn pending_json() -> Value {
    json!({
        "id": 7,
        "classification": "warn",
        "source": "FlowAI",
        "action": "restart_service:plex:systemd",
        "reason": "Plex is not responding",
        "status": "pending",
        "created_at": "2026-12-24 08:00:00",
    })
}

#[test]
fn approval_bodies_keep_their_wire_format() {
    assert_wire(pending(), pending_json());

    let resolved = PendingAction {
        status: "queued".into(),
        resolved_at: Some("2026-12-24 08:01:00".into()),
        resolved_by: Some("admin".into()),
        execution_log: Some("queued".into()),
        job_unit: Some("af-core-restart-1.service".into()),
        ..pending()
    };
    let mut resolved_json = pending_json();
    resolved_json["status"] = json!("queued");
    resolved_json["resolved_at"] = json!("2026-12-24 08:01:00");
    resolved_json["resolved_by"] = json!("admin");
    resolved_json["execution_log"] = json!("queued");
    resolved_json["job_unit"] = json!("af-core-restart-1.service");
    assert_wire(resolved.clone(), resolved_json.clone());

    assert_wire(
        PendingActionsPage {
            actions: vec![pending().into(), resolved.clone().into()],
            filter: Some("all".into()),
            count: Some(2),
            total: Some(12),
            limit: Some(100),
            offset: Some(0),
        },
        json!({
            "actions": [pending_json(), resolved_json],
            "filter": "all",
            "count": 2,
            "total": 12,
            "limit": 100,
            "offset": 0,
        }),
    );
    assert_wire(
        ActionDecision {
            status: "executed".into(),
            message: "Action approved and executed successfully.".into(),
            job_unit: None,
            action: pending(),
        },
        json!({
            "status": "executed",
            "message": "Action approved and executed successfully.",
            "action": pending_json(),
        }),
    );
    assert_wire(
        ActionDecision {
            status: "queued".into(),
            message: "Queued".into(),
            job_unit: Some("af-core-restart-1.service".into()),
            action: resolved,
        },
        json!({
            "status": "queued",
            "message": "Queued",
            "job_unit": "af-core-restart-1.service",
            "action": resolved_json,
        }),
    );
    // The conflict has always sent `job_unit`, as `null` when there is none.
    assert_wire(
        ActionAlreadyResolved {
            code: "CONFLICT".into(),
            message: "Action already resolved: executed".into(),
            status: "executed".into(),
            job_unit: None,
            action: pending(),
        },
        json!({
            "code": "CONFLICT",
            "message": "Action already resolved: executed",
            "status": "executed",
            "job_unit": null,
            "action": pending_json(),
        }),
    );
    assert_wire(
        ActionReceiptError {
            code: "RESTART_RECEIPT_PERSISTENCE_FAILED".into(),
            message: "Not saved".into(),
            status: None,
            job_unit: Some("af-core-restart-1.service".into()),
            action: pending(),
        },
        json!({
            "code": "RESTART_RECEIPT_PERSISTENCE_FAILED",
            "message": "Not saved",
            "job_unit": "af-core-restart-1.service",
            "action": pending_json(),
        }),
    );
    assert_wire(
        ActionReceiptError {
            code: "RESTART_RECEIPT_UNAVAILABLE".into(),
            message: "Not confirmed".into(),
            status: Some("unavailable".into()),
            job_unit: None,
            action: pending(),
        },
        json!({
            "code": "RESTART_RECEIPT_UNAVAILABLE",
            "message": "Not confirmed",
            "status": "unavailable",
            "action": pending_json(),
        }),
    );
}

#[test]
fn an_approval_request_with_a_missing_field_does_not_decode() {
    for field in [
        "id",
        "classification",
        "source",
        "action",
        "reason",
        "status",
        "created_at",
    ] {
        let mut raw = pending_json();
        raw.as_object_mut().unwrap().remove(field);
        let error = serde_json::from_value::<PendingAction>(raw.clone()).unwrap_err();
        assert!(error.to_string().contains(field), "{field}: {error}");

        // In a list, the entry stays visible as unreadable beside the others.
        let page: PendingActionsPage =
            serde_json::from_value(json!({ "actions": [pending_json(), raw] })).unwrap();
        assert_eq!(page.actions[0].request(), Some(&pending()));
        assert_eq!(page.actions[1].request(), None);
        let ApprovalEntry::Unreadable(entry) = &page.actions[1] else {
            panic!("{field}: the entry must be unreadable");
        };
        assert_eq!(entry.raw, raw);
        assert!(entry.error.contains(field), "{field}: {}", entry.error);
    }
    // A renamed list is an error, not an empty inbox.
    assert!(serde_json::from_value::<PendingActionsPage>(json!({ "items": [] })).is_err());
}

#[test]
fn unknown_approval_fields_are_kept_for_the_administrator() {
    let mut raw = pending_json();
    raw["expires_at"] = json!("2026-12-25T00:00:00Z");
    raw["targets"] = json!(["plex", "sonarr"]);
    let action: PendingAction = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(action.extra["expires_at"], "2026-12-25T00:00:00Z");
    assert_eq!(action.extra["targets"], json!(["plex", "sonarr"]));
    assert_eq!(action.extra.len(), 2);
    assert_eq!(serde_json::to_value(&action).unwrap(), raw);
}

#[test]
fn only_a_complete_request_with_a_known_risk_can_be_approved() {
    let with = |classification: &str, action: &str| PendingAction {
        classification: classification.into(),
        action: action.into(),
        ..pending()
    };
    for (classification, risk) in [
        ("safe", ActionRisk::Low),
        ("low", ActionRisk::Low),
        ("warn", ActionRisk::Medium),
        ("Warning", ActionRisk::Medium),
        ("medium", ActionRisk::Medium),
        (" HIGH ", ActionRisk::High),
        ("critical", ActionRisk::Critical),
    ] {
        let action = with(classification, "restart_service:plex");
        assert_eq!(action.risk(), risk, "{classification}");
        assert_eq!(action.approval_block(), None, "{classification}");
    }
    for classification in ["", "extreme"] {
        let action = with(classification, "restart_service:plex");
        assert_eq!(action.risk(), ActionRisk::Unknown);
        assert_eq!(action.approval_block(), Some(ApprovalBlock::UnknownRisk));
    }
    assert_eq!(
        with("warn", "  ").approval_block(),
        Some(ApprovalBlock::MissingAction)
    );
}

#[test]
fn the_pending_count_prefers_the_total() {
    let page = |extra: Value| {
        let mut raw = json!({ "actions": [pending_json()] });
        raw.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<PendingActionsPage>(raw).unwrap()
    };
    assert_eq!(
        page(json!({ "count": 1, "total": 40 })).matching(),
        Some(40)
    );
    assert_eq!(page(json!({ "count": 3 })).matching(), Some(3));
    assert_eq!(page(json!({})).matching(), None);
}

#[test]
fn notification_bodies_keep_their_wire_format() {
    let broadcast = Notification {
        id: 3,
        user_id: None,
        level: "critical".into(),
        title: "Disk full".into(),
        message: "Disk usage is at 97.0%".into(),
        read: Some(false),
        created_at: "2026-12-24T08:00:00+00:00".into(),
    };
    let broadcast_json = json!({
        "id": 3,
        "level": "critical",
        "title": "Disk full",
        "message": "Disk usage is at 97.0%",
        "read": false,
        "created_at": "2026-12-24T08:00:00+00:00",
    });
    let personal = Notification {
        id: 4,
        user_id: Some(9),
        read: Some(true),
        ..broadcast.clone()
    };
    let mut personal_json = broadcast_json.clone();
    personal_json["id"] = json!(4);
    personal_json["user_id"] = json!(9);
    personal_json["read"] = json!(true);
    assert_wire(
        NotificationsPage {
            notifications: vec![broadcast.clone(), personal],
            unread_count: Some(1),
        },
        json!({ "notifications": [broadcast_json, personal_json], "unread_count": 1 }),
    );
    assert_wire(
        NotificationEvent::new(broadcast),
        json!({ "type": "NOTIFICATION", "data": broadcast_json }),
    );
    assert_wire(
        NotificationAck::new("Rule updated"),
        json!({ "message": "Rule updated" }),
    );
    assert_wire(
        NotificationCreated {
            message: "Rule created".into(),
            id: Some(5),
        },
        json!({ "message": "Rule created", "id": 5 }),
    );
}

#[test]
fn rule_and_channel_bodies_keep_their_wire_format() {
    assert_wire(
        NotificationRulesList {
            rules: vec![NotificationRule {
                id: 1,
                name: "CPU high".into(),
                condition_type: "cpu_usage".into(),
                condition_value: "90".into(),
                level: "warning".into(),
                enabled: Some(true),
                created_at: "2026-12-24 08:00:00".into(),
            }],
        },
        json!({ "rules": [{
            "id": 1,
            "name": "CPU high",
            "condition_type": "cpu_usage",
            "condition_value": "90",
            "level": "warning",
            "enabled": true,
            "created_at": "2026-12-24 08:00:00",
        }] }),
    );

    let channel = NotificationChannel {
        id: 2,
        name: "Ops".into(),
        channel_type: "webhook".into(),
        config: ChannelConfig(json!({ "url": "••••••••" })),
        enabled: Some(false),
        created_at: "2026-12-24 08:00:00".into(),
        pending_deliveries: Some(0),
        last_delivery: None,
    };
    let channel_json = json!({
        "id": 2,
        "name": "Ops",
        "type": "webhook",
        "config": { "url": "••••••••" },
        "enabled": false,
        "created_at": "2026-12-24 08:00:00",
        "pending_deliveries": 0,
        "last_delivery": null,
    });
    let delivered = NotificationChannel {
        pending_deliveries: Some(1),
        last_delivery: Some(ChannelDelivery {
            id: 11,
            notification_id: None,
            status: "pending".into(),
            attempts: Some(1),
            last_error: "HTTP 503".into(),
            created_at: "2026-12-24 08:00:00".into(),
            completed_at: String::new(),
        }),
        ..channel.clone()
    };
    let mut delivered_json = channel_json.clone();
    delivered_json["pending_deliveries"] = json!(1);
    delivered_json["last_delivery"] = json!({
        "id": 11,
        "notification_id": null,
        "status": "pending",
        "attempts": 1,
        "last_error": "HTTP 503",
        "created_at": "2026-12-24 08:00:00",
        "completed_at": "",
    });
    assert_wire(
        NotificationChannelsList {
            channels: vec![channel, delivered],
        },
        json!({ "channels": [channel_json, delivered_json] }),
    );
}

#[test]
fn a_switch_or_count_that_is_missing_stays_unknown() {
    let rule: NotificationRule = serde_json::from_value(json!({ "id": 1 })).unwrap();
    assert_eq!(rule.enabled, None);
    let channel: NotificationChannel = serde_json::from_value(json!({ "id": 1 })).unwrap();
    assert_eq!((channel.enabled, channel.pending_deliveries), (None, None));
    let page: NotificationsPage =
        serde_json::from_value(json!({ "notifications": [{ "id": 1, "new_field": {} }] })).unwrap();
    assert_eq!(
        (page.unread_count, page.notifications[0].read),
        (None, None)
    );

    // Renamed lists fail instead of looking empty.
    assert!(serde_json::from_value::<NotificationsPage>(json!({ "items": [] })).is_err());
    assert!(serde_json::from_value::<NotificationRulesList>(json!({})).is_err());
    assert!(serde_json::from_value::<NotificationChannelsList>(json!({})).is_err());
}

#[test]
fn requests_match_what_the_dashboard_sent() {
    assert_wire(
        CreateNotificationRuleRequest {
            name: "CPU high".into(),
            condition_type: "cpu_usage".into(),
            condition_value: "90".into(),
            level: "warning".into(),
        },
        json!({
            "name": "CPU high",
            "condition_type": "cpu_usage",
            "condition_value": "90",
            "level": "warning",
        }),
    );
    let blank: CreateNotificationRuleRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!((blank.name.as_str(), blank.level.as_str()), ("", "warning"));

    assert_wire(
        UpdateNotificationRuleRequest {
            enabled: Some(false),
            ..Default::default()
        },
        json!({ "enabled": false }),
    );
    // `null` has always meant "keep it".
    assert_eq!(
        serde_json::from_value::<UpdateNotificationRuleRequest>(json!({ "name": null })).unwrap(),
        UpdateNotificationRuleRequest::default()
    );

    assert_wire(
        CreateNotificationChannelRequest {
            name: "Ops".into(),
            channel_type: "discord".into(),
            config: ChannelConfig(json!({ "url": "https://example.test/hook" })),
            enabled: true,
        },
        json!({
            "name": "Ops",
            "type": "discord",
            "config": { "url": "https://example.test/hook" },
            "enabled": true,
        }),
    );
    let sparse: CreateNotificationChannelRequest =
        serde_json::from_value(json!({ "name": "Ops", "type": "discord" })).unwrap();
    assert!(sparse.enabled);
    assert!(sparse.config.0.is_null());

    assert_wire(
        RegenerateRecoveryCodesRequest {
            code: "123456".into(),
            password: "pw".into(),
        },
        json!({ "code": "123456", "password": "pw" }),
    );
    assert_wire(
        RegenerateRecoveryCodesResponse {
            message: "Recovery codes regenerated".into(),
            recovery_codes: vec!["AAAA-BBBB".into()],
        },
        json!({
            "message": "Recovery codes regenerated",
            "recovery_codes": ["AAAA-BBBB"],
        }),
    );
}

#[test]
fn debug_output_holds_no_secret() {
    let config = ChannelConfig(json!({
        "url": "https://hooks.example.test/fixture-secret",
        "bot_token": "fixture-secret",
        "headers": { "Authorization": "Bearer fixture-secret" },
    }));
    let printed = [
        format!("{config:?}"),
        format!(
            "{:?}",
            CreateNotificationChannelRequest {
                name: "Ops".into(),
                channel_type: "webhook".into(),
                config: config.clone(),
                enabled: true,
            }
        ),
        format!(
            "{:?}",
            NotificationChannelsList {
                channels: vec![NotificationChannel {
                    id: 1,
                    name: "Ops".into(),
                    channel_type: "webhook".into(),
                    config,
                    enabled: Some(true),
                    created_at: String::new(),
                    pending_deliveries: None,
                    last_delivery: None,
                }],
            }
        ),
        format!(
            "{:?}",
            RegenerateRecoveryCodesRequest {
                code: "fixture-secret".into(),
                password: "fixture-secret".into(),
            }
        ),
        format!(
            "{:?}",
            RegenerateRecoveryCodesResponse {
                message: "Recovery codes regenerated".into(),
                recovery_codes: vec!["fixture-secret".into()],
            }
        ),
    ];
    for text in printed {
        assert!(!text.contains("fixture-secret"), "{text}");
    }
}
