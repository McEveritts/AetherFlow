use super::*;
use tower::ServiceExt;

#[tokio::test]
async fn managed_ingress_failure_rolls_back_previous_settings() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    let database = ensure_shared_test_db();
    env::set_var("PRIVILEGED_RUNNER_ENABLED", "true");
    let host_root = database.parent().unwrap().join("managed-apache-fixture");
    fs::create_dir_all(host_root.join("etc")).unwrap();
    fs::write(host_root.join("etc/apache2"), "not an Apache directory").unwrap();
    env::set_var("AETHERFLOW_FS_ROOT", &host_root);
    env::set_var("AETHERFLOW_CONFIG_ROOT", &host_root);
    env::set_var(
        "AETHERFLOW_RUNNER_SOCK",
        database.parent().unwrap().join("missing-runner.sock"),
    );
    let prior = AppIngressConfig {
        app_name: "test-ingress".into(),
        public_domain: "app.example.test".into(),
        external_access_enabled: true,
        listen_port: 11234,
        tls_enabled: false,
        ..Default::default()
    };
    af_db::set_app_ingress_config(&prior).unwrap();
    let result = upsert_app_ingress_config(
        prior.app_name.clone(),
        UpdateIngressReq {
            public_domain: None,
            external_access_enabled: Some(false),
            listen_port: None,
            tls_enabled: None,
        },
    )
    .await;
    assert!(result.is_err());
    let live = af_db::get_app_ingress_config(&prior.app_name)
        .unwrap()
        .unwrap();
    assert!(live.external_access_enabled);
    assert_eq!(live.public_domain, prior.public_domain);
    assert_eq!(live.listen_port, prior.listen_port);
}

#[tokio::test]
async fn role_routes_reject_last_usable_admin_demotion_and_failed_writes_without_success_audit() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let conn = af_db::get_conn().unwrap();
    conn.execute_batch("INSERT INTO users(id, username, role) VALUES(679, 'role-operator', 'admin'), (680, 'role-target', 'user'), (681, 'disabled-role-admin', 'admin'); INSERT INTO user_quotas(user_id,username,status) VALUES(681, 'disabled-role-admin', 'suspended'); CREATE TRIGGER fail_role_update BEFORE UPDATE OF role ON users WHEN NEW.id=680 BEGIN SELECT RAISE(FAIL, 'forced persistence failure'); END;").unwrap();
    drop(conn);
    let (token, _) = crate::auth::create_standard_jwt(679, &HeaderMap::new()).unwrap();
    let app = build_router();
    for (target, role, expected) in [
        (679, "user", StatusCode::BAD_REQUEST),
        (680, "admin", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PUT")
                    .uri(format!("/api/v1/admin/users/{target}/role"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({"role":role}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let conn = af_db::get_conn().unwrap();
    let success_audits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM admin_audit_log WHERE action='user_role_change'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(success_audits, 0);
    let role: String = conn
        .query_row("SELECT role FROM users WHERE id=680", [], |row| row.get(0))
        .unwrap();
    assert_eq!(role, "user");
}

#[tokio::test]
async fn ai_endpoint_settings_reject_invalid_targets_before_persistence() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let conn = af_db::get_conn().unwrap();
    conn.execute(
        "INSERT INTO users(id, username, role) VALUES(677, 'settings-contract', 'admin')",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE settings SET lm_studio_endpoint='http://localhost:1234' WHERE id=1",
        [],
    )
    .unwrap();
    drop(conn);
    let (token, _) = crate::auth::create_standard_jwt(677, &HeaderMap::new()).unwrap();
    let app = build_router();
    for (name, invalid) in [
        ("lmStudioEndpoint", "file:///etc/unused"),
        ("ollamaEndpoint", "http://169.254.169.254"),
        ("anthropicEndpoint", "https://fixture:password@example.test"),
    ] {
        let mut payload = serde_json::to_value(SettingsPayload::default()).unwrap();
        payload[name] = invalid.into();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PUT")
                    .uri("/api/v1/admin/settings")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let stored: String = af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT lm_studio_endpoint FROM settings WHERE id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, "http://localhost:1234");
    }
}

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
async fn openapi_swagger_routes_serve_zero_cdn_viewer_and_spec_with_expected_headers() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use sha2::{Digest, Sha256};
    use std::collections::HashSet;

    let app = build_router();
    let api_csp = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

    // The bare /swagger redirect uses the API policy.
    let redirect_resp = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/v1/public/swagger")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(redirect_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        redirect_resp.headers()[header::LOCATION],
        "./swagger/index.html"
    );
    assert_eq!(
        redirect_resp.headers()[header::CONTENT_SECURITY_POLICY],
        api_csp
    );

    // The viewer can load its bundled script, styles and same-origin API.
    let style_attributes = regex::Regex::new(r#"\bstyle="([^"]+)"|\bstyle:\s*'([^']+)'"#).unwrap();
    let hash = |content: &str| format!("'sha256-{}'", STANDARD.encode(Sha256::digest(content)));
    for path in [
        "/api/v1/public/swagger/",
        "/api/v1/public/swagger/index.html",
        "/api/public/swagger/index.html",
    ] {
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "path={path}");
        let ct = resp.headers()[header::CONTENT_TYPE].to_str().unwrap();
        assert!(ct.starts_with("text/html"), "path={path} ct={ct}");
        if path.starts_with("/api/public/") {
            assert_eq!(resp.headers()["deprecation"], "true");
            let link = resp.headers()[header::LINK].to_str().unwrap();
            assert_eq!(
                link,
                r#"</api/v1/public/swagger/index.html>; rel="successor-version""#
            );
        }
        let (parts, body) = resp.into_parts();
        let csp = parts.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024).await.unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("../openapi.yaml"), "path={path}");
        assert!(
            !html.contains("http://") && !html.contains("https://"),
            "OpenAPI viewer HTML at {path} must not contain external http:// or https:// URLs"
        );

        let directives: HashMap<_, _> = csp
            .split("; ")
            .map(|directive| directive.split_once(' ').unwrap())
            .collect();
        let script = html
            .split_once("<script>")
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        let style = html
            .split_once("<style>")
            .unwrap()
            .1
            .split_once("</style>")
            .unwrap()
            .0;
        assert_eq!(directives["default-src"], "'none'", "path={path}");
        assert_eq!(directives["script-src"], hash(script), "path={path}");
        assert_eq!(directives["style-src"], hash(style), "path={path}");
        assert_eq!(directives["img-src"], "data:", "path={path}");
        assert_eq!(directives["connect-src"], "'self'", "path={path}");
        assert_eq!(directives["frame-ancestors"], "'none'", "path={path}");
        let allowed: HashSet<_> = directives["style-src-attr"]
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let mut expected = HashSet::from(["'unsafe-hashes'".to_owned()]);
        for captures in style_attributes.captures_iter(&html) {
            let style = captures.get(1).or_else(|| captures.get(2)).unwrap();
            expected.insert(hash(style.as_str()));
        }
        assert_eq!(allowed, expected, "path={path}");
    }

    // Raw OpenAPI YAML uses the API policy, including decoded asset names.
    for spec_path in [
        "/api/v1/public/openapi.yaml",
        "/api/v1/public/swagger/openapi.yaml",
        "/api/v1/public/swagger/doc.yaml",
        "/api/public/swagger/%6fpenapi.yaml",
    ] {
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(spec_path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "spec_path={spec_path}");
        let ct = resp.headers()[header::CONTENT_TYPE].to_str().unwrap();
        assert!(
            ct.starts_with("application/yaml"),
            "spec_path={spec_path} ct={ct}"
        );
        assert_eq!(resp.headers()[header::CONTENT_SECURITY_POLICY], api_csp);
        let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let yaml = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(yaml.contains("openapi: 3.1.0"), "spec_path={spec_path}");
    }

    // Unknown Swagger assets use the API policy.
    let missing_resp = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/v1/public/swagger/nonexistent.js")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        missing_resp.headers()[header::CONTENT_SECURITY_POLICY],
        api_csp
    );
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
