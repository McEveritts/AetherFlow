use super::*;

#[test]
fn avatar_uri_allowlist_blocks_svg_html_and_unsafe_schemes() {
    for rejected in [
        "",
        "javascript:alert(1)",
        "data:image/svg+xml;base64,PHN2ZyBvbmxvYWQ9YWxlcnQoMSk+PC9zdmc+",
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
        "http://insecure.example.com/avatar.png",
        "https://user:pass@example.com/avatar.png",
        "//evil.example.com/avatar.png",
        "/uploads/../../etc/passwd",
        "data:image/png;base64,not-valid-base64!!!",
    ] {
        assert!(
            validate_avatar_uri(rejected).is_err(),
            "expected {rejected} to be rejected"
        );
    }
    for accepted in [
        "https://cdn.example.com/avatars/u1.png",
        "/uploads/avatars/u1.webp",
        "data:image/png;base64,iVBORw0KGgo=",
        "data:image/webp;base64,UklGRg==",
    ] {
        assert!(
            validate_avatar_uri(accepted).is_ok(),
            "expected {accepted} to be accepted"
        );
    }
}

#[tokio::test]
async fn broadcast_notifications_dismiss_per_user_without_mutating_shared_row() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();

    let (broadcast_id, u1_notif_id, u2_notif_id) = {
        let conn = af_db::get_conn().unwrap();
        conn.execute_batch(
            "DELETE FROM notification_reads;
                 DELETE FROM notifications;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notifications (user_id, level, title, message, read)
                 VALUES (NULL, 'warning', 'Broadcast Alert', 'System-wide notice', 0)",
            [],
        )
        .unwrap();
        let b_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO notifications (user_id, level, title, message, read)
                 VALUES (7101, 'info', 'User1 Alert', 'Only user 1', 0)",
            [],
        )
        .unwrap();
        let u1_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO notifications (user_id, level, title, message, read)
                 VALUES (7102, 'info', 'User2 Alert', 'Only user 2', 0)",
            [],
        )
        .unwrap();
        let u2_id = conn.last_insert_rowid();
        (b_id, u1_id, u2_id)
    };

    let u1 = AuthUser {
        user_id: 7101,
        username: "notif-u1".into(),
        role: "user".into(),
        jti: "jti-u1".into(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };
    let u2 = AuthUser {
        user_id: 7102,
        username: "notif-u2".into(),
        role: "user".into(),
        jti: "jti-u2".into(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };

    let query_default = || PageQuery {
        limit: 50,
        offset: 0,
        action: String::new(),
        username: String::new(),
    };

    // User 1 marks the broadcast notification read -> removed for user 1 only
    let resp = mark_notification_read(Path(broadcast_id), Extension(u1.clone())).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let u1_resp = get_notifications(Extension(u1.clone()), Query(query_default())).await;
    assert_eq!(u1_resp.status(), StatusCode::OK);
    let u1_list: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(u1_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(u1_list["unread_count"], 1);
    let u1_ids: Vec<i64> = u1_list["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    assert_eq!(u1_ids, vec![u1_notif_id]);

    // User 2 STILL sees both the broadcast and their own notification unread
    let u2_resp = get_notifications(Extension(u2.clone()), Query(query_default())).await;
    assert_eq!(u2_resp.status(), StatusCode::OK);
    let u2_list: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(u2_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(u2_list["unread_count"], 2);
    let u2_ids: Vec<i64> = u2_list["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    assert!(u2_ids.contains(&broadcast_id));
    assert!(u2_ids.contains(&u2_notif_id));

    // Broadcast row itself MUST remain read = 0
    let broadcast_read: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT read FROM notifications WHERE id = ?1",
            params![broadcast_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(broadcast_read, 0);

    // User 2 dismisses all -> User 2 unread_count = 0, broadcast row still read = 0
    let dismiss_resp = dismiss_all_notifications(Extension(u2.clone())).await;
    assert_eq!(dismiss_resp.status(), StatusCode::OK);
    let u2_after_resp = get_notifications(Extension(u2.clone()), Query(query_default())).await;
    assert_eq!(u2_after_resp.status(), StatusCode::OK);
    let u2_after: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(u2_after_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(u2_after["unread_count"], 0);
    assert!(u2_after["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| n["id"].as_i64() != Some(broadcast_id)));
    let broadcast_read_after: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT read FROM notifications WHERE id = ?1",
            params![broadcast_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(broadcast_read_after, 0);

    // DB failure during dismiss_all_notifications returns 500 instead of silent 200
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_notif_reads BEFORE INSERT ON notification_reads
                 BEGIN SELECT RAISE(ABORT, 'simulated db error'); END;",
        )
        .unwrap();
    }
    let err_resp = dismiss_all_notifications(Extension(u1)).await;
    assert_eq!(err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute_batch("DROP TRIGGER IF EXISTS fail_notif_reads;")
            .unwrap();
    }
}
