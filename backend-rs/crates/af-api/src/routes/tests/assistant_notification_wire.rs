//! The JSON of the approval, notification and metadata handlers, compared with
//! what they sent before their bodies became shared types.
use super::*;
use af_models::api_assistant::MediaMetadataRecord;
use af_models::api_notifications::{
    ActionAlreadyResolved, ActionDecision, ChannelConfig, CreateNotificationChannelRequest,
    CreateNotificationRuleRequest, NotificationChannelsList, NotificationRulesList,
    NotificationsPage, PendingAction, PendingActionsPage, UpdateNotificationRuleRequest,
};
use axum::extract::{Extension, Path, Query};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

async fn body(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// The dashboard's view of a body loses nothing the server sent.
#[track_caller]
fn assert_reads_back<T: Serialize + DeserializeOwned>(body: &Value) {
    let typed: T = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(&serde_json::to_value(typed).unwrap(), body);
}

fn admin() -> AuthUser {
    AuthUser {
        user_id: 951,
        username: "wire-admin".into(),
        role: "admin".into(),
        jti: String::new(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    }
}

#[tokio::test]
async fn approval_handlers_keep_their_wire_format() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    af_db::get_conn()
        .unwrap()
        .execute_batch(
            "DELETE FROM pending_actions;
             INSERT INTO pending_actions (id, classification, source, action, reason, status, created_at)
             VALUES (71, 'warn', 'FlowAI', 'restart_service:plex:systemd', 'Not responding', 'pending', '2026-12-24 08:00:00');",
        )
        .unwrap();
    let pending = json!({
        "id": 71,
        "classification": "warn",
        "source": "FlowAI",
        "action": "restart_service:plex:systemd",
        "reason": "Not responding",
        "status": "pending",
        "created_at": "2026-12-24 08:00:00",
    });

    let (status, page) = body(list_pending_actions(None, Query(HashMap::new())).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        page,
        json!({
            "actions": [pending],
            "filter": "pending",
            "count": 1,
            "total": 1,
            "limit": 100,
            "offset": 0,
        })
    );
    assert_reads_back::<PendingActionsPage>(&page);

    let (status, one) =
        body(crate::notifications_ext::get_pending_action(None, Path(71)).await).await;
    assert_eq!((status, &one), (StatusCode::OK, &pending));
    assert_reads_back::<PendingAction>(&one);

    let (status, mut rejected) =
        body(reject_action(Path(71), Extension(admin()), HeaderMap::new()).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_reads_back::<ActionDecision>(&rejected);
    assert!(rejected["action"]["resolved_at"].is_string());
    let resolved_at = rejected["action"]["resolved_at"].take();
    let mut resolved = pending;
    resolved["status"] = json!("rejected");
    resolved["resolved_by"] = json!("wire-admin");
    resolved["resolved_at"] = Value::Null;
    assert_eq!(
        rejected,
        json!({ "status": "rejected", "message": "Action rejected", "action": resolved })
    );

    let (status, conflict) =
        body(approve_action(Path(71), Extension(admin()), HeaderMap::new()).await).await;
    resolved["resolved_at"] = resolved_at;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        conflict,
        json!({
            "code": "CONFLICT",
            "message": "Action already resolved: rejected",
            "status": "rejected",
            "job_unit": null,
            "action": resolved,
        })
    );
    assert_reads_back::<ActionAlreadyResolved>(&conflict);
}

#[tokio::test]
async fn notification_handlers_keep_their_wire_format() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    af_db::get_conn()
        .unwrap()
        .execute_batch(
            "DELETE FROM notification_reads; DELETE FROM notifications;
             DELETE FROM notification_rules; DELETE FROM notification_channels;
             INSERT INTO notifications (id, user_id, level, title, message, read, created_at)
             VALUES (81, NULL, 'critical', 'Disk full', 'Disk usage is at 97.0%', 0, '2026-12-24 08:00:00'),
                    (82, 951, 'info', 'Hello', 'Only you', 1, '2026-12-24 07:00:00');",
        )
        .unwrap();
    let page = PageQuery {
        limit: 50,
        offset: 0,
        action: String::new(),
        username: String::new(),
    };
    let (status, notifications) =
        body(get_notifications(Extension(admin()), Query(page)).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        notifications,
        json!({
            "notifications": [
                {
                    "id": 81,
                    "level": "critical",
                    "title": "Disk full",
                    "message": "Disk usage is at 97.0%",
                    "read": false,
                    "created_at": "2026-12-24 08:00:00",
                },
                {
                    "id": 82,
                    "user_id": 951,
                    "level": "info",
                    "title": "Hello",
                    "message": "Only you",
                    "read": true,
                    "created_at": "2026-12-24 07:00:00",
                },
            ],
            "unread_count": 1,
        })
    );
    assert_reads_back::<NotificationsPage>(&notifications);
    assert_eq!(
        body(mark_notification_read(Path(81), Extension(admin())).await).await,
        (
            StatusCode::OK,
            json!({ "message": "Notification marked as read" })
        )
    );
    assert_eq!(
        body(dismiss_all_notifications(Extension(admin())).await).await,
        (
            StatusCode::OK,
            json!({ "message": "All notifications dismissed" })
        )
    );

    let (status, created) = body(
        create_notification_rule(Json(CreateNotificationRuleRequest {
            name: "CPU high".into(),
            condition_type: "cpu_usage".into(),
            condition_value: "90".into(),
            level: "warning".into(),
        }))
        .await,
    )
    .await;
    let rule_id = created["id"].as_i64().unwrap();
    assert_eq!(
        (status, created),
        (
            StatusCode::CREATED,
            json!({ "message": "Rule created", "id": rule_id })
        )
    );
    assert_eq!(
        body(
            update_notification_rule(
                Path(rule_id),
                Json(UpdateNotificationRuleRequest {
                    enabled: Some(false),
                    ..Default::default()
                }),
            )
            .await
        )
        .await,
        (StatusCode::OK, json!({ "message": "Rule updated" }))
    );
    let (_, rules) = body(get_notification_rules().await).await;
    assert_reads_back::<NotificationRulesList>(&rules);
    let created_at = rules["rules"][0]["created_at"].clone();
    assert!(created_at.is_string());
    assert_eq!(
        rules,
        json!({ "rules": [{
            "id": rule_id,
            "name": "CPU high",
            "condition_type": "cpu_usage",
            "condition_value": "90",
            "level": "warning",
            "enabled": false,
            "created_at": created_at,
        }] })
    );
    assert_eq!(
        body(delete_notification_rule(Path(rule_id)).await).await,
        (StatusCode::OK, json!({ "message": "Rule deleted" }))
    );

    let (status, created) = body(
        create_notification_channel(Json(CreateNotificationChannelRequest {
            name: "Ops".into(),
            channel_type: "telegram".into(),
            config: ChannelConfig(
                json!({ "bot_token": "123:fixture-secret", "chat_id": "-100200" }),
            ),
            enabled: true,
        }))
        .await,
    )
    .await;
    let channel_id = created["id"].as_i64().unwrap();
    assert_eq!(
        (status, created),
        (
            StatusCode::CREATED,
            json!({ "message": "Channel created", "id": channel_id })
        )
    );
    let (_, channels) = body(get_notification_channels().await).await;
    assert_reads_back::<NotificationChannelsList>(&channels);
    assert!(!channels.to_string().contains("fixture-secret"));
    let channel = &channels["channels"][0];
    assert_eq!(
        channels,
        json!({ "channels": [{
            "id": channel_id,
            "name": "Ops",
            "type": "telegram",
            "config": channel["config"],
            "enabled": true,
            "created_at": channel["created_at"],
            "pending_deliveries": 0,
            "last_delivery": null,
        }] })
    );
    assert_eq!(
        body(delete_notification_channel(Path(channel_id)).await).await,
        (StatusCode::OK, json!({ "message": "Channel deleted" }))
    );
}

#[tokio::test]
async fn metadata_handlers_keep_their_wire_format() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    af_db::get_conn()
        .unwrap()
        .execute_batch(
            "DELETE FROM media_metadata;
             INSERT INTO media_metadata (id, file_path, filename, title, enriched_at)
             VALUES (91, '/media/Movie.mkv', 'Movie.mkv', 'Movie', '2026-12-24T08:00:00+00:00');",
        )
        .unwrap();
    let (status, results) = body(crate::intelligence::metadata_results().await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        results,
        json!([{
            "id": 91,
            "file_path": "/media/Movie.mkv",
            "filename": "Movie.mkv",
            "title": "Movie",
            "year": "",
            "language": "",
            "quality": "",
            "subtitles_json": "[]",
            "enriched_at": "2026-12-24T08:00:00+00:00",
        }])
    );
    assert_reads_back::<Vec<MediaMetadataRecord>>(&results);

    let (status, idle) = body(crate::intelligence::metadata_status().await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        idle,
        json!({
            "scanning": false,
            "status": "completed",
            "partial": false,
            "truncated": false,
            "next_cursor": null,
            "progress": 0.0,
            "total": 0,
            "done": 0,
            "processed": 0,
            "results": [],
            "error": "",
        })
    );
}
