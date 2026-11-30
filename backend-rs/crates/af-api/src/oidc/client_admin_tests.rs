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
            json!({"configured": false, "redirectUri": null})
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
            "redirectUri": "https://panel.example/api/v1/public/auth/google/callback",
        })
    );
    let raw = provider.to_string();
    assert!(!raw.contains("google-fixture-secret"), "{raw}");
    assert!(!raw.contains("google-client-id"), "{raw}");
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
}
