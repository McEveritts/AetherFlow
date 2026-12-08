use super::*;
use serde_json::json;

#[test]
fn quota_bytes_round_trip_as_integers_through_grid_rows() {
    let amount = 107_374_182_400_i64;
    for value in [
        json!(amount),
        json!(amount as f64),
        json!(amount.to_string()),
        json!("107374182400.0"),
    ] {
        let rows = grid_rows::<UserQuota>(&json!([{
            "userId": 9, "quotaBytes": value, "usedBytes": 25, "future": true
        }]));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["quota_bytes"].as_i64(), Some(amount));
        let quota = decode::<UserQuota>(&rows[0]);
        assert_eq!(quota.quota_bytes, Some(amount));
        assert_eq!(quota.used_bytes, Some(25));
        assert_eq!(quota.extra["future"], true);
    }
}

#[test]
fn integer_counters_reject_fractional_nonfinite_and_out_of_range_values() {
    for value in [
        json!(1.5),
        json!("1.5"),
        json!("NaN"),
        json!("inf"),
        json!(u64::MAX),
        json!("9223372036854775808"),
        json!("-9223372036854775809"),
        json!(9_223_372_036_854_775_808.0),
        Value::Null,
        json!(false),
    ] {
        let quota = decode::<UserQuota>(&json!({"quota_bytes": value, "username": "kept"}));
        assert_eq!(quota.quota_bytes, None);
        assert_eq!(quota.username, "kept");
    }
    for value in [i64::MIN, i64::MAX, 9_007_199_254_740_993] {
        for encoded in [json!(value), json!(value.to_string())] {
            assert_eq!(
                decode::<UserQuota>(&json!({"quota_bytes": encoded})).quota_bytes,
                Some(value)
            );
        }
    }
}

#[test]
fn mediaflow_contracts_preserve_service_and_queue_extensions() {
    let service: MediaFlowServiceContract = serde_json::from_value(json!({
        "id":"sonarr","installed":true,"auto_configured":false,
        "wired":true,"webUiUrl":"/apps/sonarr","future":42
    }))
    .unwrap();
    assert_eq!(service.installed, Some(true));
    assert_eq!(service.auto_configured, Some(false));
    assert_eq!(service.wired, Some(true));
    assert_eq!(service.web_ui_url.as_deref(), Some("/apps/sonarr"));
    assert_eq!(serde_json::to_value(service).unwrap()["future"], 42);
    let jobs = vec![
        json!({"status":"PENDING_APPROVAL"}),
        json!({"status":"PROCESSING"}),
        json!({"status":"COMPLETED","originalSize":100,"newSize":40}),
        json!({"status":"COMPLETED","originalSize":20,"newSize":30}),
    ];
    let queue = MediaFlowQueueSummary::from_jobs(&jobs);
    assert_eq!((queue.queued, queue.pending, queue.processing), (4, 1, 1));
    assert_eq!(queue.saved_bytes, 60.0);
    let mut value = serde_json::to_value(queue).unwrap();
    value["future"] = json!("kept");
    let decoded: MediaFlowQueueSummary = serde_json::from_value(value).unwrap();
    assert_eq!(decoded.extra["future"], "kept");

    let record: MediaFlowQueueRecord = serde_json::from_value(json!({
        "status": "PENDING_APPROVAL",
        "originalSize": 2048,
        "sourceFingerprint": "v1:sha256:abcdef012345",
        "sourceSize": 2048,
        "identityBound": true,
        "future": "retained"
    }))
    .unwrap();
    assert_eq!(
        record.source_fingerprint.as_deref(),
        Some("v1:sha256:abcdef012345")
    );
    assert_eq!(record.source_size, Some(2048.0));
    assert_eq!(record.identity_bound, Some(true));
    assert_eq!(record.extra["future"], "retained");
}

#[test]
fn domain_aliases_defaults_and_extensions_deserialize() {
    let user: UserRecord =
        serde_json::from_value(json!({"id":1,"totpEnabled":1,"isOauth":true,"custom":7})).unwrap();
    assert!(user.user().totp_enabled);
    assert!(user.user().is_oauth);
    assert_eq!(user.extra["custom"], 7);
    let ingress: IngressConfig = serde_json::from_value(
        json!({"app_name":"sonarr","public_domain":"media.example.com","tls_enabled":true}),
    )
    .unwrap();
    assert!(ingress.config().tls_enabled);
    assert_eq!(ingress.app_name, "sonarr");
    let quota: UserQuota =
        serde_json::from_value(json!({"userId":9,"quotaBytes":"1000","usedBytes":250})).unwrap();
    assert_eq!(quota.user_id, 9);
    assert_eq!(quota.quota_bytes, Some(1000));
    let audit: AuditLog =
        serde_json::from_value(json!({"targetId":42,"createdAt":"today","extra":true})).unwrap();
    assert_eq!(audit.target_id, "42");
    assert_eq!(audit.extra["extra"], true);
    let action: ActionApprovalRequest =
        serde_json::from_value(json!({"riskLevel":"high","parameters":{"service":"sonarr"}}))
            .unwrap();
    assert_eq!(action.risk_level, "high");
    assert_eq!(
        decode::<ActionScope>(&action.parameters).service,
        Some(json!("sonarr"))
    );
    let channel: NotificationChannel =
        serde_json::from_value(json!({"type":"telegram","config":{"chat_id":"42"}})).unwrap();
    assert_eq!(channel.kind, "telegram");
    let rule: NotificationRule =
        serde_json::from_value(json!({"conditionType":"cpu_usage","conditionValue":90})).unwrap();
    assert_eq!(rule.condition_value, "90");
    let node: ClusterNode =
        serde_json::from_value(json!({"id":7,"lastHeartbeat":"today","metrics":{"cpu_usage":12}}))
            .unwrap();
    assert_eq!(node.id, "7");
    assert_eq!(node.metrics["cpu_usage"], Some(12.0));
    let share: SharePolicyRecord =
        serde_json::from_value(json!({"id":5,"path":"a","custom":true})).unwrap();
    assert_eq!(share.id, "5");
    assert_eq!(share.extra["custom"], true);
}
