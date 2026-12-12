use super::{consume_live_ws_ticket, issue_ws_ticket_for_session, websocket_message_for_session};

#[test]
fn websocket_progress_filters_installer_output_per_recipient() {
    let message = serde_json::json!({
        "type": "package:progress", "package_id": "sonarr", "job_id": "job-42",
        "action": "update", "status": "updating", "progress": 42,
        "started_at": "fixture", "line": "PASSWORD=private-installer-output",
        "message": "PASSWORD=private-installer-output", "stderr": "TOKEN=private-installer-output",
    })
    .to_string();
    let admin = websocket_message_for_session(message.clone(), true).unwrap();
    assert!(
        !admin.contains("private-installer-output"),
        "raw secrets must be redacted for admin"
    );
    assert!(
        admin.contains("[REDACTED]"),
        "sanitized secrets must be marked REDACTED"
    );
    let admin_val: serde_json::Value = serde_json::from_str(&admin).unwrap();
    assert_eq!(admin_val["job_id"], "job-42");
    assert_eq!(admin_val["package_id"], "sonarr");
    assert_eq!(admin_val["status"], "updating");
    assert_eq!(admin_val["progress"], 42);
    assert_eq!(admin_val["line"], "PASSWORD=[REDACTED]");

    let ordinary = websocket_message_for_session(message, false).unwrap();
    assert!(!ordinary.contains("private-installer-output"));
    let ordinary: serde_json::Value = serde_json::from_str(&ordinary).unwrap();
    assert_eq!(ordinary["job_id"], "job-42");
    assert_eq!(ordinary["package_id"], "sonarr");
    assert_eq!(ordinary["status"], "updating");
    assert_eq!(ordinary["progress"], 42);
    assert_eq!(ordinary["line"], "Updating application.");
    assert!(ordinary.get("stderr").is_none());
    assert!(ordinary.get("message").is_none());
}

#[test]
fn established_websocket_privileges_are_revoked_and_never_promoted() {
    let connection = rusqlite::Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL DEFAULT 'admin', role TEXT NOT NULL, sessions_revoked_after INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE active_sessions (jti TEXT PRIMARY KEY, user_id INTEGER NOT NULL, expires_at TEXT NOT NULL);
             CREATE TABLE revoked_tokens (jti TEXT PRIMARY KEY, expires_at TEXT NOT NULL);
             INSERT INTO users VALUES (1, 'admin', 'admin', 0);
             INSERT INTO active_sessions VALUES ('ws-sess-1', 1, datetime('now', '+1 hour'));",
        )
        .unwrap();
    let ticket = issue_ws_ticket_for_session(1, "ws-sess-1", "127.0.0.1");
    let mut entry = consume_live_ws_ticket(&connection, &ticket).unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(true)
    );
    connection
        .execute("UPDATE users SET role='user' WHERE id=1", [])
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(false)
    );
    connection
        .execute("UPDATE users SET role='admin' WHERE id=1", [])
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(false)
    );
    connection
        .execute("DELETE FROM active_sessions WHERE jti = 'ws-sess-1'", [])
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        None
    );
    connection
        .execute(
            "INSERT INTO active_sessions VALUES ('ws-sess-1', 1, datetime('now', '+1 hour'))",
            [],
        )
        .unwrap();
    connection.execute("DELETE FROM users", []).unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        None
    );
    connection.execute_batch("DROP TABLE users").unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        None
    );
}

/// Mirrors what `POST /api/v1/auth/refresh` commits: the old JTI leaves `active_sessions`,
/// is revoked, and its successor is recorded. No rotation grace entry is created, which is
/// the state every socket reaches 10 s after the refresh.
fn rotate_session(connection: &rusqlite::Connection, user_id: i64, old_jti: &str, new_jti: &str) {
    connection
        .execute(
            "DELETE FROM active_sessions WHERE jti = ?1",
            rusqlite::params![old_jti],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO revoked_tokens VALUES (?1, datetime('now', '+1 hour'))",
            rusqlite::params![old_jti],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO active_sessions VALUES (?1, ?2, datetime('now', '+1 hour'))",
            rusqlite::params![new_jti, user_id],
        )
        .unwrap();
    crate::auth::insert_session_successor(
        old_jti.to_string(),
        new_jti.to_string(),
        std::time::Instant::now() + std::time::Duration::from_secs(3600),
    );
}

#[test]
fn open_websocket_follows_session_refresh_until_logout() {
    let connection = rusqlite::Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL DEFAULT 'admin', role TEXT NOT NULL, sessions_revoked_after INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE active_sessions (jti TEXT PRIMARY KEY, user_id INTEGER NOT NULL, expires_at TEXT NOT NULL);
             CREATE TABLE revoked_tokens (jti TEXT PRIMARY KEY, expires_at TEXT NOT NULL);
             INSERT INTO users VALUES (1, 'admin', 'admin', 0), (2, 'member', 'user', 0);
             INSERT INTO active_sessions VALUES ('ws-rotate-1', 1, datetime('now', '+1 hour'));",
        )
        .unwrap();
    let ticket = issue_ws_ticket_for_session(1, "ws-rotate-1", "127.0.0.1");
    let mut entry = consume_live_ws_ticket(&connection, &ticket).unwrap();

    // Each refresh keeps the open socket authorized and rebinds it to the live session.
    rotate_session(&connection, 1, "ws-rotate-1", "ws-rotate-2");
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(true)
    );
    assert_eq!(entry.session_jti, "ws-rotate-2");
    rotate_session(&connection, 1, "ws-rotate-2", "ws-rotate-3");
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(true)
    );
    assert_eq!(entry.session_jti, "ws-rotate-3");

    // Credential revocation still closes it.
    connection
        .execute(
            "UPDATE users SET sessions_revoked_after = 1 WHERE id = 1",
            [],
        )
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        None
    );
    connection
        .execute(
            "UPDATE users SET sessions_revoked_after = 0 WHERE id = 1",
            [],
        )
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        Some(true)
    );

    // Logging out the refreshed session closes the socket.
    connection
        .execute("DELETE FROM active_sessions WHERE jti = 'ws-rotate-3'", [])
        .unwrap();
    connection
        .execute(
            "INSERT INTO revoked_tokens VALUES ('ws-rotate-3', datetime('now', '+1 hour'))",
            [],
        )
        .unwrap();
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut entry),
        None
    );

    // A recorded successor that belongs to another account never authorizes the socket.
    connection
        .execute_batch(
            "INSERT INTO active_sessions VALUES ('ws-rotate-other', 1, datetime('now', '+1 hour'));",
        )
        .unwrap();
    let ticket = issue_ws_ticket_for_session(1, "ws-rotate-other", "127.0.0.1");
    let mut other = consume_live_ws_ticket(&connection, &ticket).unwrap();
    rotate_session(&connection, 2, "ws-rotate-other", "ws-rotate-member");
    assert_eq!(
        super::refresh_ws_authorization(&connection, &mut other),
        None
    );

    // Drop this test's hops from the process-wide rotation map.
    for old_jti in ["ws-rotate-1", "ws-rotate-2", "ws-rotate-other"] {
        crate::auth::evict_rotation_grace_for_family("", old_jti);
    }
}

#[test]
fn issued_websocket_tickets_are_single_use_and_reject_deleted_users() {
    let connection = rusqlite::Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL DEFAULT 'u', role TEXT NOT NULL, sessions_revoked_after INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE active_sessions (jti TEXT PRIMARY KEY, user_id INTEGER NOT NULL, expires_at TEXT NOT NULL);
             CREATE TABLE revoked_tokens (jti TEXT PRIMARY KEY, expires_at TEXT NOT NULL);
             INSERT INTO users VALUES (1, 'admin', 'admin', 0), (2, 'member', 'user', 0);
             INSERT INTO active_sessions VALUES ('ws-u1', 1, datetime('now', '+1 hour')), ('ws-u2', 2, datetime('now', '+1 hour'));",
        )
        .unwrap();
    let ticket = issue_ws_ticket_for_session(1, "ws-u1", "127.0.0.1");
    assert_eq!(
        consume_live_ws_ticket(&connection, &ticket)
            .unwrap()
            .user_id,
        1
    );
    assert!(consume_live_ws_ticket(&connection, &ticket).is_none());
    let demoted_ticket = issue_ws_ticket_for_session(1, "ws-u1", "127.0.0.1");
    connection
        .execute("UPDATE users SET role='user' WHERE id=1", [])
        .unwrap();
    assert!(
        !consume_live_ws_ticket(&connection, &demoted_ticket)
            .unwrap()
            .diagnostics_allowed
    );
    let admin_ticket = issue_ws_ticket_for_session(1, "ws-u1", "127.0.0.1");
    connection
        .execute("UPDATE users SET role='admin' WHERE id=1", [])
        .unwrap();
    assert!(
        consume_live_ws_ticket(&connection, &admin_ticket)
            .unwrap()
            .diagnostics_allowed
    );
    let deleted_ticket = issue_ws_ticket_for_session(1, "ws-u1", "127.0.0.1");
    let live_ticket = issue_ws_ticket_for_session(2, "ws-u2", "127.0.0.1");
    connection
        .execute("DELETE FROM users WHERE id = 1", [])
        .unwrap();
    assert!(consume_live_ws_ticket(&connection, &deleted_ticket).is_none());
    assert_eq!(
        consume_live_ws_ticket(&connection, &live_ticket)
            .unwrap()
            .user_id,
        2
    );
    connection.execute("DROP TABLE users", []).unwrap();
    let unavailable_ticket = issue_ws_ticket_for_session(2, "ws-u2", "127.0.0.1");
    assert!(consume_live_ws_ticket(&connection, &unavailable_ticket).is_none());
}

#[test]
fn peer_websocket_telemetry_filters_services_and_marketplace_by_grant() {
    use af_db::peers::{AccessLevel, AccessMap};

    let metrics = serde_json::json!({
        "type": "METRICS_UPDATE",
        "data": {
            "system": { "cpu_usage": 31 },
            "services": {
                "sonarr": {
                    "id": "sonarr",
                    "status": "running",
                    "api_key": "synthetic-secret",
                    "log_line": "PASSWORD=installer-secret"
                }
            }
        }
    })
    .to_string();

    // No services access -> services stripped to null, system telemetry retained.
    let no_services = AccessMap {
        settings: AccessLevel::Read,
        ..Default::default()
    };
    let filtered = super::websocket_message_for_peer_session(metrics.clone(), &no_services)
        .expect("system telemetry still delivered");
    let parsed: serde_json::Value = serde_json::from_str(&filtered).unwrap();
    assert_eq!(parsed["data"]["system"]["cpu_usage"], 31);
    assert!(parsed["data"]["services"].is_null());

    // Services read without marketplace read -> sanitized viewer projection (no secrets/raw log).
    let services_only = AccessMap {
        services: AccessLevel::Read,
        ..Default::default()
    };
    let filtered = super::websocket_message_for_peer_session(metrics.clone(), &services_only)
        .expect("services projection delivered");
    let parsed: serde_json::Value = serde_json::from_str(&filtered).unwrap();
    assert_eq!(parsed["data"]["services"]["sonarr"]["status"], "running");
    assert!(parsed["data"]["services"]["sonarr"]
        .get("api_key")
        .is_none());
    assert!(!filtered.contains("synthetic-secret"));
    assert!(!filtered.contains("installer-secret"));

    // Services + marketplace read -> full metrics update with diagnostic secrets redacted.
    let both = AccessMap {
        services: AccessLevel::Read,
        marketplace: AccessLevel::Read,
        ..Default::default()
    };
    let passed = super::websocket_message_for_peer_session(metrics.clone(), &both).unwrap();
    assert!(!passed.contains("installer-secret"));
    let parsed_both: serde_json::Value = serde_json::from_str(&passed).unwrap();
    assert_eq!(
        parsed_both["data"]["services"]["sonarr"]["status"],
        "running"
    );
    assert_eq!(
        parsed_both["data"]["services"]["sonarr"]["log_line"],
        "PASSWORD=[REDACTED]"
    );

    // package:progress is dropped without marketplace read and redacted with marketplace read.
    let progress = serde_json::json!({
        "type": "package:progress",
        "package_id": "sonarr",
        "job_id": "job-7",
        "action": "update",
        "status": "updating",
        "progress": 50,
        "line": "TOKEN=super-secret-value"
    })
    .to_string();
    assert!(super::websocket_message_for_peer_session(progress.clone(), &services_only).is_none());
    let allowed_progress = super::websocket_message_for_peer_session(progress, &both)
        .expect("marketplace read receives redacted progress");
    assert!(!allowed_progress.contains("super-secret-value"));
    assert!(allowed_progress.contains("[REDACTED]"));
}

#[test]
fn peer_revocation_wake_classification_handles_matches_isolation_and_lag() {
    use crate::peers::RevocationEvent;
    use af_db::peers::AccessMap;
    use tokio::sync::broadcast::error::RecvError;

    let binding = super::WsPeerBinding {
        link_id: "link-a".to_string(),
        grant_id: "grant-1".to_string(),
        run_as_user_id: 1,
        access: AccessMap::default(),
    };

    assert_eq!(
        super::classify_revocation_recv(
            Ok(RevocationEvent::LinkRevoked {
                link_id: "link-a".to_string(),
                peer_name: "peer-a".to_string(),
            }),
            &binding,
        ),
        super::RevocationWakeOutcome::CloseNow
    );
    assert_eq!(
        super::classify_revocation_recv(
            Ok(RevocationEvent::LinkRevoked {
                link_id: "link-other".to_string(),
                peer_name: "peer-other".to_string(),
            }),
            &binding,
        ),
        super::RevocationWakeOutcome::Ignore
    );
    assert_eq!(
        super::classify_revocation_recv(
            Ok(RevocationEvent::GrantRevoked {
                link_id: "link-a".to_string(),
                grant_id: "grant-1".to_string(),
                run_as_user_id: 1,
            }),
            &binding,
        ),
        super::RevocationWakeOutcome::CloseNow
    );
    assert_eq!(
        super::classify_revocation_recv(
            Ok(RevocationEvent::GrantRevoked {
                link_id: "link-a".to_string(),
                grant_id: "grant-2".to_string(),
                run_as_user_id: 1,
            }),
            &binding,
        ),
        super::RevocationWakeOutcome::RecheckDb
    );
    assert_eq!(
        super::classify_revocation_recv(
            Ok(RevocationEvent::GrantRevoked {
                link_id: "link-other".to_string(),
                grant_id: "grant-other".to_string(),
                run_as_user_id: 1,
            }),
            &binding,
        ),
        super::RevocationWakeOutcome::Ignore
    );
    assert_eq!(
        super::classify_revocation_recv(Err(RecvError::Lagged(7)), &binding),
        super::RevocationWakeOutcome::RecheckDb
    );
    assert_eq!(
        super::classify_revocation_recv(Err(RecvError::Closed), &binding),
        super::RevocationWakeOutcome::RecheckDb
    );
}
