//! HTTP contract tests for the identity-provider admin routes behind the production router.

use super::token_endpoint::authenticate_oidc_client;
use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use rusqlite::params;
use serde_json::{json, Value};
use std::env;
use tower::ServiceExt;

struct Admin {
    app: Router,
    token: String,
}

impl Admin {
    fn seeded(user_id: i64, role: &str) -> Self {
        ensure_shared_test_db();
        af_db::get_conn()
            .unwrap()
            .execute(
                "INSERT INTO users (id, username, role) VALUES (?1, ?2, ?3)",
                params![user_id, format!("oidc-admin-{user_id}"), role],
            )
            .unwrap();
        let (token, _) = crate::auth::create_standard_jwt(user_id, &HeaderMap::new()).unwrap();
        Self {
            app: crate::routes::build_router(),
            token,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost:8080")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn create(&self, body: Value) -> Value {
        let (status, created) = self
            .call("POST", "/api/v1/admin/oidc/clients", Some(body))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        created
    }

    async fn listed(&self, client_id: &str) -> Value {
        let (status, list) = self.call("GET", "/api/v1/admin/oidc/clients", None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        list["clients"]
            .as_array()
            .unwrap()
            .iter()
            .find(|client| client["id"] == client_id)
            .cloned()
            .expect("client is listed")
    }
}

fn audit_count(action: &str, target_id: &str) -> i64 {
    af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM admin_audit_log WHERE action = ?1 AND target_type = 'oidc_client' AND target_id = ?2",
            params![action, target_id],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn client_list_reports_type_and_auth_method_and_update_matches_create_validation() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let admin = Admin::seeded(811, "admin");
    let confidential = admin
        .create(json!({"name": "Grafana", "redirect_uris": ["https://grafana.example/login/generic_oauth"]}))
        .await;
    let public = admin
        .create(
            json!({"name": "Cli", "redirect_uris": ["http://localhost:9999/cb"], "public": true}),
        )
        .await;
    let confidential_id = confidential["client_id"].as_str().unwrap().to_string();
    let public_id = public["client_id"].as_str().unwrap().to_string();

    let listed = admin.listed(&confidential_id).await;
    assert_eq!(listed["public"], false);
    assert_eq!(listed["token_endpoint_auth_method"], "client_secret_basic");
    assert!(listed.get("client_secret_hash").is_none());
    let listed = admin.listed(&public_id).await;
    assert_eq!(listed["public"], true);
    assert_eq!(listed["token_endpoint_auth_method"], "none");

    let path = format!("/api/v1/admin/oidc/clients/{confidential_id}");
    for invalid in [
        json!({}),
        json!({"public": true}),
        json!({"name": "   "}),
        json!({"name": 7}),
        json!({"redirect_uris": []}),
        json!({"redirect_uris": "https://grafana.example/cb"}),
        json!({"redirect_uris": ["http://grafana.example/cb"]}),
        json!({"redirect_uris": ["https://user:pass@grafana.example/cb"]}),
        json!({"redirect_uris": ["https://grafana.example/cb#fragment"]}),
        json!({"redirect_uris": ["app.immich:///oauth-callback"]}),
        json!({"name": "Renamed", "redirect_uris": ["ftp://grafana.example/cb"]}),
    ] {
        let (status, body) = admin.call("PATCH", &path, Some(invalid.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}: {body}");
    }
    // Authorization matches exactly, so neither write path stores padded URIs.
    for padded in [
        " https://grafana.example/cb",
        "https://grafana.example/cb ",
        "https://grafana.example/cb\n",
        "\thttps://grafana.example/cb",
        "\u{a0}https://grafana.example/cb",
        "https://grafana.example/c\nb",
        "\u{1}https://grafana.example/cb",
    ] {
        for (method, target) in [
            ("PATCH", path.as_str()),
            ("POST", "/api/v1/admin/oidc/clients"),
        ] {
            let body = json!({"name": "Padded", "redirect_uris": [padded]});
            let (status, response) = admin.call(method, target, Some(body)).await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{method} {padded:?}: {response}"
            );
            assert!(
                response.to_string().contains("whitespace"),
                "{method} {padded:?}: {response}"
            );
        }
    }
    let unchanged = admin.listed(&confidential_id).await;
    assert_eq!(unchanged["name"], "Grafana");
    assert_eq!(audit_count("oidc_client_update", &confidential_id), 0);

    let (status, renamed) = admin
        .call("PATCH", &path, Some(json!({"name": "  Dashboards  "})))
        .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Dashboards");
    assert_eq!(
        renamed["redirect_uris"],
        json!(["https://grafana.example/login/generic_oauth"])
    );
    assert_eq!(renamed["public"], false);

    let uris = json!(["https://dash.example/a", "http://127.0.0.1:3000/b"]);
    let (status, moved) = admin
        .call("PATCH", &path, Some(json!({"redirect_uris": uris})))
        .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(moved["name"], "Dashboards");
    assert_eq!(moved["redirect_uris"], uris);
    assert_eq!(admin.listed(&confidential_id).await, moved);
    assert_eq!(audit_count("oidc_client_update", &confidential_id), 2);
    // Editing never changes the secret.
    assert_eq!(
        authenticate_oidc_client(
            &confidential_id,
            confidential["client_secret"].as_str().unwrap(),
            false
        )
        .ok(),
        Some(false)
    );

    let (status, _) = admin
        .call(
            "PATCH",
            "/api/v1/admin/oidc/clients/missing",
            Some(json!({"name": "Nobody"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rotate_secret_replaces_confidential_secrets_without_revoking_tokens() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    let admin = Admin::seeded(812, "admin");
    let confidential = admin
        .create(json!({"name": "Immich", "redirect_uris": ["https://photos.example/auth/login"]}))
        .await;
    let client_id = confidential["client_id"].as_str().unwrap().to_string();
    let old_secret = confidential["client_secret"].as_str().unwrap().to_string();
    af_db::get_conn()
        .unwrap()
        .execute(
            "INSERT INTO oidc_refresh_tokens (token, client_id, user_id, expires_at, revoked) VALUES ('refresh-hash', ?1, 812, '2099-01-01 00:00:00', 0)",
            params![client_id],
        )
        .unwrap();

    let (status, rotated) = admin
        .call(
            "POST",
            &format!("/api/v1/admin/oidc/clients/{client_id}/rotate-secret"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["client_id"], client_id.as_str());
    let new_secret = rotated["client_secret"].as_str().unwrap();
    assert_eq!(new_secret.len(), 64);
    assert_ne!(new_secret, old_secret);
    assert!(authenticate_oidc_client(&client_id, &old_secret, false).is_err());
    assert_eq!(
        authenticate_oidc_client(&client_id, new_secret, false).ok(),
        Some(false)
    );
    let revoked: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT revoked FROM oidc_refresh_tokens WHERE client_id = ?1",
            params![client_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revoked, 0, "rotation must not revoke issued tokens");
    assert_eq!(audit_count("oidc_client_rotate_secret", &client_id), 1);
    let logged_secret: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM admin_audit_log WHERE instr(detail, ?1) > 0",
            params![new_secret],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(logged_secret, 0, "secrets are never audit-logged");

    let public = admin
        .create(json!({"name": "Spa", "redirect_uris": ["https://spa.example/cb"], "token_endpoint_auth_method": "none"}))
        .await;
    let public_id = public["client_id"].as_str().unwrap();
    let (status, body) = admin
        .call(
            "POST",
            &format!("/api/v1/admin/oidc/clients/{public_id}/rotate-secret"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "PUBLIC_CLIENT", "{body}");
    assert_eq!(admin.listed(public_id).await["public"], true);
    assert_eq!(audit_count("oidc_client_rotate_secret", public_id), 0);

    let (status, _) = admin
        .call(
            "POST",
            "/api/v1/admin/oidc/clients/missing/rotate-secret",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let member = Admin::seeded(813, "user");
    for (method, path) in [
        ("GET", "/api/v1/admin/oidc/provider".to_string()),
        ("PATCH", format!("/api/v1/admin/oidc/clients/{client_id}")),
        (
            "POST",
            format!("/api/v1/admin/oidc/clients/{client_id}/rotate-secret"),
        ),
    ] {
        let (status, _) = member.call(method, &path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn provider_summary_equals_the_discovery_document_and_never_leaks_google_secrets() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    env::remove_var("OIDC_ISSUER");
    env::remove_var("GOOGLE_CLIENT_ID");
    env::remove_var("GOOGLE_CLIENT_SECRET");
    env::remove_var("GOOGLE_REDIRECT_URI");
    let admin = Admin::seeded(814, "admin");
    af_db::get_conn()
        .unwrap()
        .execute("DELETE FROM google_oauth_config WHERE id = 1", [])
        .unwrap();

    for issuer_override in [None, Some("https://id.example.test/")] {
        match issuer_override {
            Some(value) => env::set_var("OIDC_ISSUER", value),
            None => env::remove_var("OIDC_ISSUER"),
        }
        let (status, discovery) = admin
            .call("GET", "/.well-known/openid-configuration", None)
            .await;
        assert_eq!(status, StatusCode::OK, "{discovery}");
        let (status, provider) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
        assert_eq!(status, StatusCode::OK, "{provider}");
        for (summary, document) in [
            ("issuer", "issuer"),
            ("authorizationEndpoint", "authorization_endpoint"),
            ("tokenEndpoint", "token_endpoint"),
            ("userinfoEndpoint", "userinfo_endpoint"),
            ("jwksUri", "jwks_uri"),
            ("revocationEndpoint", "revocation_endpoint"),
            ("introspectionEndpoint", "introspection_endpoint"),
            (
                "deviceAuthorizationEndpoint",
                "device_authorization_endpoint",
            ),
            ("scopes", "scopes_supported"),
            ("grantTypes", "grant_types_supported"),
            ("pkce", "code_challenge_methods_supported"),
        ] {
            assert!(!provider[summary].is_null(), "{summary}");
            assert_eq!(provider[summary], discovery[document], "{summary}");
        }
        assert_eq!(
            provider["signingAlg"],
            discovery["id_token_signing_alg_values_supported"][0]
        );
        assert_eq!(
            provider["discoveryUrl"],
            format!(
                "{}/.well-known/openid-configuration",
                discovery["issuer"].as_str().unwrap()
            )
        );
        assert_eq!(
            provider["googleLogin"],
            json!({
                "configured": false,
                "source": "none",
                "redirectUri": null,
                "clientId": "",
                "hasClientSecret": false,
                "allowedEmails": "",
                "allowedDomains": "",
                "envConfigured": false,
            })
        );
    }
    let (_, provider) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
    assert_eq!(provider["issuer"], "https://id.example.test");

    env::set_var("GOOGLE_CLIENT_ID", "google-client-id");
    env::set_var("GOOGLE_CLIENT_SECRET", "google-fixture-secret");
    env::set_var(
        "GOOGLE_REDIRECT_URI",
        "https://panel.example/api/v1/public/auth/google/callback",
    );
    let (status, provider) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        provider["googleLogin"],
        json!({
            "configured": true,
            "source": "env",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "clientId": "",
            "hasClientSecret": false,
            "allowedEmails": "",
            "allowedDomains": "",
            "envConfigured": true,
        })
    );
    let raw = provider.to_string();
    assert!(!raw.contains("google-fixture-secret"), "{raw}");
    assert!(!raw.contains("google-client-id"), "{raw}");
    env::remove_var("OIDC_ISSUER");
    env::remove_var("GOOGLE_CLIENT_ID");
    env::remove_var("GOOGLE_CLIENT_SECRET");
    env::remove_var("GOOGLE_REDIRECT_URI");
}

#[tokio::test]
async fn provider_summary_over_a_peer_tunnel_needs_a_configured_public_url() {
    if run_plugin_test_in_subprocess() {
        return;
    }
    env::remove_var("OIDC_ISSUER");
    env::remove_var("PUBLIC_URL");
    ensure_shared_test_db();
    let app = crate::routes::build_router();
    // What the tunnel listener dispatches: trusted peer identity and no Host header.
    let summary = || async {
        let request = Request::builder()
            .uri("/api/v1/admin/oidc/provider")
            .extension(crate::auth::PeerPrincipal {
                link_id: "link".to_string(),
                link_name: "controller".to_string(),
                local_server: "remote".to_string(),
                grant_id: "grant".to_string(),
                run_as_user_id: 815,
                run_as_username: "peer:controller".to_string(),
                access: af_db::peers::AccessMap::default(),
                origin_operator: None,
                request_id: "request".to_string(),
            })
            .extension(crate::auth::AuthUser {
                user_id: 815,
                username: "peer:controller".to_string(),
                role: "admin".to_string(),
                jti: "peer-grant:grant".to_string(),
                plugin_id: None,
                plugin_scopes: Vec::new(),
            })
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };

    let unavailable = summary().await;
    assert_eq!(
        unavailable["issuerUnavailableReason"],
        "PEER_REQUEST_WITHOUT_PUBLIC_URL"
    );
    for key in [
        "issuer",
        "discoveryUrl",
        "authorizationEndpoint",
        "tokenEndpoint",
        "userinfoEndpoint",
        "jwksUri",
        "revocationEndpoint",
        "introspectionEndpoint",
        "deviceAuthorizationEndpoint",
    ] {
        assert!(unavailable[key].is_null(), "{key}: {unavailable}");
    }
    assert!(
        !unavailable.to_string().contains("localhost"),
        "{unavailable}"
    );
    assert_eq!(unavailable["signingAlg"], "RS256");
    assert_eq!(unavailable["scopes"], json!(["openid", "profile", "email"]));

    for (key, value) in [
        ("PUBLIC_URL", "https://remote.example.test/"),
        ("OIDC_ISSUER", "https://id.remote.example.test"),
    ] {
        env::set_var(key, value);
        let provider = summary().await;
        assert!(provider["issuerUnavailableReason"].is_null(), "{provider}");
        assert_eq!(provider["issuer"], value.trim_end_matches('/'));
    }
    env::remove_var("OIDC_ISSUER");
    env::remove_var("PUBLIC_URL");
}

#[tokio::test]
async fn google_oauth_admin_routes_enforce_permissions_validation_encryption_precedence_and_cleanup(
) {
    if run_plugin_test_in_subprocess() {
        return;
    }

    struct EnvAndDbGuard {
        prev_aes: Option<std::ffi::OsString>,
    }
    impl Drop for EnvAndDbGuard {
        fn drop(&mut self) {
            for key in [
                "GOOGLE_CLIENT_ID",
                "GOOGLE_CLIENT_SECRET",
                "GOOGLE_REDIRECT_URI",
                "AETHERFLOW_GOOGLE_ALLOWED_EMAILS",
                "AETHERFLOW_GOOGLE_ALLOWED_DOMAINS",
            ] {
                env::remove_var(key);
            }
            if let Ok(conn) = af_db::get_conn() {
                let _ = conn.execute("DELETE FROM google_oauth_config WHERE id = 1", []);
            }
            match &self.prev_aes {
                Some(v) => env::set_var("AES_MASTER_KEY", v),
                None => env::remove_var("AES_MASTER_KEY"),
            }
            let _ = af_db::init_aes_key();
        }
    }

    let _cleanup = EnvAndDbGuard {
        prev_aes: env::var_os("AES_MASTER_KEY"),
    };
    for key in [
        "GOOGLE_CLIENT_ID",
        "GOOGLE_CLIENT_SECRET",
        "GOOGLE_REDIRECT_URI",
        "AETHERFLOW_GOOGLE_ALLOWED_EMAILS",
        "AETHERFLOW_GOOGLE_ALLOWED_DOMAINS",
    ] {
        env::remove_var(key);
    }

    let admin = Admin::seeded(816, "admin");
    let member = Admin::seeded(817, "user");
    af_db::get_conn()
        .unwrap()
        .execute("DELETE FROM google_oauth_config WHERE id = 1", [])
        .unwrap();

    env::set_var("AES_MASTER_KEY", "b".repeat(64));
    af_db::init_aes_key().unwrap();

    // Non-admins cannot mutate Google OAuth settings.
    for (method, body) in [
        (
            "PUT",
            Some(json!({
                "clientId": "id",
                "clientSecret": "sec",
                "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            })),
        ),
        ("DELETE", None),
    ] {
        let (status, _) = member.call(method, "/api/v1/admin/oidc/google", body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
    }

    // Peer tunnel principals are strictly blocked even with admin role.
    for method in ["PUT", "DELETE"] {
        let req = Request::builder()
            .method(method)
            .uri("/api/v1/admin/oidc/google")
            .extension(crate::auth::PeerPrincipal {
                link_id: "link".to_string(),
                link_name: "controller".to_string(),
                local_server: "remote".to_string(),
                grant_id: "grant".to_string(),
                run_as_user_id: 816,
                run_as_username: "peer:controller".to_string(),
                access: af_db::peers::AccessMap::read_write_all(),
                origin_operator: None,
                request_id: "req-1".to_string(),
            })
            .extension(crate::auth::AuthUser {
                user_id: 816,
                username: "peer:controller".to_string(),
                role: "admin".to_string(),
                jti: "peer-grant:grant".to_string(),
                plugin_id: None,
                plugin_scopes: Vec::new(),
            })
            .body(Body::from(
                json!({
                    "clientId": "id",
                    "clientSecret": "sec",
                    "redirectUri": "https://panel.example/api/v1/public/auth/google/callback"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = admin.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} via peer");
    }

    // Initial save without clientSecret returns GOOGLE_SECRET_REQUIRED.
    let (status, body) = admin
        .call(
            "PUT",
            "/api/v1/admin/oidc/google",
            Some(json!({
                "clientId": "client-1.apps.googleusercontent.com",
                "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "GOOGLE_SECRET_REQUIRED", "{body}");

    // Reject invalid inputs and unknown fields.
    for invalid in [
        json!({
            "clientId": "   ",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "has space",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "   ",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "enc:v1:forged",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": " https://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "http://panel.example/api/v1/public/auth/google/callback",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback#frag",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "allowedEmails": "not-an-email",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "allowedDomains": "user@example.com",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "allowedDomains": "https://example.com",
        }),
        json!({
            "clientId": "valid-id",
            "clientSecret": "sec",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "unknownField": true,
        }),
    ] {
        let (status, body) = admin
            .call("PUT", "/api/v1/admin/oidc/google", Some(invalid.clone()))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}: {body}");
    }

    // Valid save encrypts secret at rest, exposes no secret, and activates login immediately.
    let secret_value = "db-google-client-secret-98765";
    let put_req = Request::builder()
        .method("PUT")
        .uri("/api/v1/admin/oidc/google")
        .header(header::HOST, "localhost:8080")
        .header(header::AUTHORIZATION, format!("Bearer {}", admin.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "clientId": "  db-client-1.apps.googleusercontent.com  ",
                "clientSecret": secret_value,
                "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
                "allowedEmails": "Alice@Example.com, alice@example.com\nBob@Example.org",
                "allowedDomains": "Example.COM, sub.example.org, example.com",
            })
            .to_string(),
        ))
        .unwrap();
    let put_resp = admin.app.clone().oneshot(put_req).await.unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    assert_eq!(put_resp.headers()[header::CACHE_CONTROL], "no-store");
    let put_bytes = axum::body::to_bytes(put_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let put_json: Value = serde_json::from_slice(&put_bytes).unwrap();
    assert!(!put_json.to_string().contains(secret_value));
    assert_eq!(
        put_json["googleLogin"],
        json!({
            "configured": true,
            "source": "database",
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
            "clientId": "db-client-1.apps.googleusercontent.com",
            "hasClientSecret": true,
            "allowedEmails": "alice@example.com, bob@example.org",
            "allowedDomains": "example.com, sub.example.org",
            "envConfigured": false,
        })
    );

    let (stored_secret, audit_leaks): (String, i64) = {
        let conn = af_db::get_conn().unwrap();
        let secret_col: String = conn
            .query_row(
                "SELECT client_secret FROM google_oauth_config WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let leaks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM admin_audit_log WHERE instr(detail, ?1) > 0",
                params![secret_value],
                |r| r.get(0),
            )
            .unwrap();
        (secret_col, leaks)
    };
    assert!(stored_secret.starts_with("enc:v1:"));
    assert!(!stored_secret.contains(secret_value));
    assert_eq!(audit_leaks, 0);

    let (status, setup_check) = admin
        .call("GET", "/api/v1/public/auth/setup/check", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(setup_check["googleLoginAvailable"], true);

    let (status, start_json) = admin
        .call("GET", "/api/v1/public/auth/google/login?format=json", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let auth_url = start_json["authorizationUrl"].as_str().unwrap();
    assert!(auth_url.contains("db-client-1.apps.googleusercontent.com"));
    assert!(!auth_url.contains(secret_value));

    // Updating metadata with omitted or empty clientSecret preserves the stored secret.
    let (status, updated) = admin
        .call(
            "PUT",
            "/api/v1/admin/oidc/google",
            Some(json!({
                "clientId": "db-client-2.apps.googleusercontent.com",
                "clientSecret": "",
                "redirectUri": "https://panel2.example/api/v1/public/auth/google/callback",
                "allowedEmails": "",
                "allowedDomains": "",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["googleLogin"]["hasClientSecret"], true);
    assert_eq!(
        updated["googleLogin"]["clientId"],
        "db-client-2.apps.googleusercontent.com"
    );
    let af_db::StoredGoogleOAuth::Configured(loaded) = af_db::load_google_oauth_config()
        .unwrap()
        .expect("db config")
    else {
        panic!("expected Configured DB config");
    };
    assert_eq!(loaded.client_secret.expose_secret(), secret_value);

    // DB config takes full bundle precedence over env vars, including blank allowlists.
    env::set_var("GOOGLE_CLIENT_ID", "env-client-should-not-win");
    env::set_var("GOOGLE_CLIENT_SECRET", "env-secret-should-not-win");
    env::set_var(
        "GOOGLE_REDIRECT_URI",
        "https://env.example/api/v1/public/auth/google/callback",
    );
    env::set_var("AETHERFLOW_GOOGLE_ALLOWED_EMAILS", "env-user@example.com");
    env::set_var("AETHERFLOW_GOOGLE_ALLOWED_DOMAINS", "env-domain.org");

    let (status, provider) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(provider["googleLogin"]["source"], "database");
    assert_eq!(provider["googleLogin"]["envConfigured"], true);
    assert_eq!(provider["googleLogin"]["allowedEmails"], "");
    assert_eq!(provider["googleLogin"]["allowedDomains"], "");
    assert!(!provider.to_string().contains("env-client-should-not-win"));
    assert!(!provider.to_string().contains("env-secret-should-not-win"));

    let (_, start_json) = admin
        .call("GET", "/api/v1/public/auth/google/login?format=json", None)
        .await;
    assert!(start_json["authorizationUrl"]
        .as_str()
        .unwrap()
        .contains("db-client-2.apps.googleusercontent.com"));

    // An undecryptable DB row fails closed even while env vars are set.
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE google_oauth_config SET client_secret = 'enc:v1:corrupted' WHERE id = 1",
            [],
        )
        .unwrap();
    let (_, broken_provider) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
    assert_eq!(broken_provider["googleLogin"]["configured"], false);
    assert_eq!(broken_provider["googleLogin"]["source"], "database");
    assert_eq!(broken_provider["googleLogin"]["hasClientSecret"], false);
    assert_eq!(broken_provider["googleLogin"]["envConfigured"], true);
    let (status, _) = admin
        .call("GET", "/api/v1/public/auth/google/login?format=json", None)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, missing_sec) = admin
        .call(
            "PUT",
            "/api/v1/admin/oidc/google",
            Some(json!({
                "clientId": "db-client-2.apps.googleusercontent.com",
                "redirectUri": "https://panel2.example/api/v1/public/auth/google/callback",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing_sec["code"], "GOOGLE_SECRET_REQUIRED");

    // Supplying a fresh secret recovers from a corrupted ciphertext row.
    let (status, recovered) = admin
        .call(
            "PUT",
            "/api/v1/admin/oidc/google",
            Some(json!({
                "clientId": "db-client-3.apps.googleusercontent.com",
                "clientSecret": "recovered-secret-value",
                "redirectUri": "https://panel3.example/api/v1/public/auth/google/callback",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{recovered}");
    assert_eq!(recovered["googleLogin"]["configured"], true);
    assert_eq!(recovered["googleLogin"]["hasClientSecret"], true);

    // Deleting the DB row restores env fallback (and then "none" when env vars are cleared).
    let del_req = Request::builder()
        .method("DELETE")
        .uri("/api/v1/admin/oidc/google")
        .header(header::HOST, "localhost:8080")
        .header(header::AUTHORIZATION, format!("Bearer {}", admin.token))
        .body(Body::empty())
        .unwrap();
    let del_resp = admin.app.clone().oneshot(del_req).await.unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert_eq!(del_resp.headers()[header::CACHE_CONTROL], "no-store");
    let del_bytes = axum::body::to_bytes(del_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let del_json: Value = serde_json::from_slice(&del_bytes).unwrap();
    assert_eq!(
        del_json["googleLogin"],
        json!({
            "configured": true,
            "source": "env",
            "redirectUri": "https://env.example/api/v1/public/auth/google/callback",
            "clientId": "",
            "hasClientSecret": false,
            "allowedEmails": "",
            "allowedDomains": "",
            "envConfigured": true,
        })
    );

    env::remove_var("GOOGLE_CLIENT_ID");
    env::remove_var("GOOGLE_CLIENT_SECRET");
    env::remove_var("GOOGLE_REDIRECT_URI");
    let (_, cleared) = admin.call("GET", "/api/v1/admin/oidc/provider", None).await;
    assert_eq!(cleared["googleLogin"]["configured"], false);
    assert_eq!(cleared["googleLogin"]["source"], "none");
}
