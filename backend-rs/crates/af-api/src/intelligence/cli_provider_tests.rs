//! The CLI providers and the model catalog through the HTTP handlers.

use super::audit_tests::init_ai_test_settings;
use super::flowai::run_chat_session;
use super::{
    call_configured_ai, get_ai_catalog, get_ai_providers_status, resolve_provider_settings,
    test_ai_connection,
};
use crate::auth::AuthUser;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Extension, Json};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn user(role: &str) -> AuthUser {
    AuthUser {
        user_id: 7,
        username: role.to_string(),
        role: role.to_string(),
        jti: String::new(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    }
}

async fn body(response: Response) -> (StatusCode, Value, String) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value, text)
}

/// A fake Claude Code that is signed in unless `<home>/signed-out` exists, and
/// every other CLI reported missing.
fn install_fake_claude() -> PathBuf {
    let root = std::env::temp_dir().join(format!("af-cli-provider-{}", uuid::Uuid::new_v4()));
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let binary = root.join("claude");
    std::fs::write(
        &binary,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.332 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then
  if [ -f "$HOME/signed-out" ]; then echo '{"loggedIn":false}'; exit 1; fi
  echo '{"loggedIn":true,"authMethod":"claude.ai","email":"person@example.com"}'; exit 0
fi
cat > "$HOME/in.ndjson"
if [ -f "$HOME/signed-out" ]; then
  echo '{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}'; exit 1
fi
echo '{"type":"result","subtype":"success","is_error":false,"result":"reply from fake claude"}'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("AF_AI_CLI_HOME", &home);
    std::env::set_var("AF_CLAUDE_CLI", &binary);
    for variable in ["AF_CODEX_CLI", "AF_GEMINI_CLI", "AF_ANTIGRAVITY_CLI"] {
        std::env::set_var(variable, root.join("missing"));
    }
    home
}

fn clear_ai_environment() {
    for variable in [
        "AF_AI_ALLOW_USER_CLOUD_PROVIDERS",
        "GEMINI_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "OLLAMA_ENDPOINT",
        "LM_STUDIO_ENDPOINT",
    ] {
        std::env::remove_var(variable);
    }
}

fn update(sql: &str) {
    af_db::get_conn().unwrap().execute(sql, []).unwrap();
}

fn provider<'a>(catalog: &'a Value, id: &str) -> Option<&'a Value> {
    catalog["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
}

async fn catalog(role: &str) -> (Value, String) {
    let (status, value, text) = body(get_ai_catalog(Extension(user(role))).await).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    (value, text)
}

#[tokio::test]
async fn catalog_is_filtered_by_role_and_never_exposes_keys_or_endpoints() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    clear_ai_environment();
    install_fake_claude();
    init_ai_test_settings();

    let app = axum::Router::new().route(
        "/api/tags",
        axum::routing::get(|| async {
            Json(json!({ "models": [{ "name": "llama3:8b" }, { "name": "qwen3:14b" }] }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    update(&format!(
        "UPDATE settings SET ollama_endpoint = '{endpoint}', lm_studio_endpoint = '', \
         openai_api_key = 'sk-catalog-private', ai_provider = 'claude-cli', ai_model = 'opus', \
         claude_cli_enabled = 1, codex_cli_enabled = 1 WHERE id = 1"
    ));

    let (member, text) = catalog("user").await;
    let ids: Vec<&str> = member["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["ollama", "lm-studio", "anthropic-local"]);
    // The server default is off limits to this member, so another is offered.
    assert_eq!(member["defaultProvider"], "ollama");
    assert_eq!(member["defaultModel"], "llama3:8b");
    for private in [endpoint.as_str(), "sk-catalog-private", "claude", "/tmp"] {
        assert!(!text.contains(private), "leaked {private}: {text}");
    }
    let ollama = provider(&member, "ollama").unwrap();
    assert_eq!(ollama["kind"], "local");
    assert_eq!(ollama["source"], "endpoint");
    assert_eq!(ollama["selectable"], true);
    assert_eq!(
        ollama["models"][1],
        json!({ "id": "qwen3:14b", "label": "qwen3:14b", "default": false, "legacy": false, "discovered": true })
    );
    let unset = provider(&member, "lm-studio").unwrap();
    assert_eq!(unset["configured"], false);
    assert_eq!(unset["source"], "none");

    let (admin, text) = catalog("admin").await;
    assert_eq!(admin["providers"].as_array().unwrap().len(), 9);
    assert_eq!(admin["defaultProvider"], "claude-cli");
    assert_eq!(admin["defaultModel"], "opus");
    assert!(!text.contains("sk-catalog-private") && !text.contains(&endpoint));
    let claude = provider(&admin, "claude-cli").unwrap();
    assert_eq!(claude["source"], "cli");
    assert_eq!(claude["enabled"], true);
    assert_eq!(claude["selectable"], true);
    assert_eq!(claude["models"][0]["id"], "opus");
    assert_eq!(claude["models"][0]["default"], true);
    // Enabled but not installed, and installed-or-not but disabled.
    let codex = provider(&admin, "codex-cli").unwrap();
    assert_eq!(codex["enabled"], true);
    assert_eq!(codex["selectable"], false);
    assert_eq!(provider(&admin, "gemini-acp").unwrap()["enabled"], false);
    let openai = provider(&admin, "openai").unwrap();
    assert_eq!(openai["source"], "key");
    assert_eq!(openai["selectable"], true);
    assert!(openai["models"].as_array().unwrap().len() > 1);
    assert_eq!(provider(&admin, "gemini").unwrap()["selectable"], false);

    std::env::set_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS", "true");
    let (member, text) = catalog("user").await;
    assert!(provider(&member, "claude-cli").is_some());
    assert!(provider(&member, "openai").is_some());
    assert_eq!(member["defaultProvider"], "claude-cli");
    assert!(!text.contains("sk-catalog-private") && !text.contains(&endpoint));

    server.abort();
}

#[tokio::test]
async fn provider_status_is_admin_only_and_reports_probes_without_accounts() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    clear_ai_environment();
    let home = install_fake_claude();
    init_ai_test_settings();
    update("UPDATE settings SET claude_cli_enabled = 1 WHERE id = 1");
    let status = |role: &str, refresh: &str| {
        let query = serde_json::from_value(json!({ "refresh": refresh })).unwrap();
        get_ai_providers_status(Extension(user(role)), Query(query))
    };

    assert_eq!(status("user", "").await.status(), StatusCode::FORBIDDEN);
    let (code, value, text) = body(status("admin", "1").await).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    assert!(!text.contains("person@example.com"));
    assert_eq!(value["runAs"]["home"], home.to_str().unwrap());
    assert!(!value["runAs"]["user"].as_str().unwrap().is_empty());
    assert_eq!(value["providers"].as_array().unwrap().len(), 9);
    let claude = provider(&value, "claude-cli").unwrap();
    assert_eq!(claude["enabled"], true);
    assert_eq!(claude["installed"], true);
    assert_eq!(claude["version"], "2.1.332");
    assert_eq!(
        claude["auth"],
        json!({ "state": "logged_in", "method": "claude.ai", "account": null })
    );
    assert!(claude["loginCommand"]
        .as_str()
        .unwrap()
        .contains("auth login"));
    assert!(claude["models"][0].is_string());
    assert!(claude["error"].is_null());
    assert!(claude["checkedAt"].as_str().unwrap().ends_with('Z'));
    let codex = provider(&value, "codex-cli").unwrap();
    assert_eq!(codex["installed"], false);
    assert!(codex["binary"].is_null());
    assert_eq!(codex["auth"]["state"], "unknown");
    let local = provider(&value, "ollama").unwrap();
    assert_eq!(local["kind"], "local");
    assert!(local["reachable"].is_boolean() && local["endpoint"].is_string());

    // Cached until a refresh outside the floor, then probed again.
    std::fs::write(home.join("signed-out"), "").unwrap();
    let (_, value, _) = body(status("admin", "").await).await;
    assert_eq!(
        provider(&value, "claude-cli").unwrap()["auth"]["state"],
        "logged_in"
    );
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let (_, value, _) = body(status("admin", "true").await).await;
    assert_eq!(
        provider(&value, "claude-cli").unwrap()["auth"]["state"],
        "logged_out"
    );
}

#[tokio::test]
async fn chat_and_server_calls_route_to_the_selected_cli_provider() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    clear_ai_environment();
    let home = install_fake_claude();
    init_ai_test_settings();

    let chat = |role: &'static str, model: &'static str, hint: &'static str| {
        run_chat_session(
            Some(user(role)),
            false,
            "",
            "",
            "",
            model,
            hint,
            Vec::new(),
            "route me".to_string(),
        )
    };

    // Disabled providers are refused even when a request names them.
    let (status, _, text) = body(chat("admin", "", "claude-cli").await).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("AI_PROVIDER_DISABLED"));

    update(
        "UPDATE settings SET claude_cli_enabled = 1, ai_provider = 'claude-cli', \
         ai_model = 'opus' WHERE id = 1",
    );
    for (model, hint) in [("", ""), ("haiku", "claude-cli"), ("sonnet", "")] {
        let (status, _, text) = body(chat("admin", model, hint).await).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("reply from fake claude"), "{text}");
    }
    assert!(std::fs::read_to_string(home.join("in.ndjson"))
        .unwrap()
        .contains("route me"));
    let (status, _, text) = body(chat("admin", "gpt-6.1-sol", "claude-cli").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert_eq!(
        call_configured_ai(&resolve_provider_settings(), "system", "prompt")
            .await
            .unwrap(),
        "reply from fake claude"
    );

    let (status, _, text) = body(chat("user", "", "").await).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    std::env::set_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS", "true");
    let (status, _, text) = body(chat("user", "", "").await).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    std::fs::write(home.join("signed-out"), "").unwrap();
    let (status, _, text) = body(chat("admin", "", "").await).await;
    assert_eq!(status, StatusCode::FAILED_DEPENDENCY, "{text}");
    assert!(text.contains("AI_CLI_NOT_LOGGED_IN"));
    // Members get the stable code without host diagnostics.
    let (status, _, text) = body(chat("user", "", "").await).await;
    assert_eq!(status, StatusCode::FAILED_DEPENDENCY);
    assert!(text.contains("AI_CLI_NOT_LOGGED_IN"));
    assert!(!text.contains("/login"), "{text}");

    std::env::set_var("AF_CLAUDE_CLI", home.join("missing"));
    let (status, _, text) = body(chat("admin", "", "").await).await;
    assert_eq!(status, StatusCode::FAILED_DEPENDENCY, "{text}");
    assert!(text.contains("AI_CLI_NOT_INSTALLED"));
}

#[tokio::test]
async fn connection_test_runs_one_turn_for_enabled_or_draft_enabled_clis() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    clear_ai_environment();
    install_fake_claude();
    init_ai_test_settings();
    let check = |request: Value| test_ai_connection(Extension(user("admin")), Json(request));

    let (status, _, text) = body(check(json!({ "provider": "claude-cli" })).await).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("AI_PROVIDER_DISABLED"));

    for draft in ["claudeCliEnabled", "claude_cli_enabled"] {
        let (status, _, text) =
            body(check(json!({ "provider": "claude-cli", draft: true, "model": "opus" })).await)
                .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("claude-cli connection successful"), "{text}");
    }
    let (status, _, text) = body(
        check(
            json!({ "provider": "claude-cli", "claudeCliEnabled": true, "model": "gpt-6.1-sol" }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let (status, _, text) =
        body(check(json!({ "provider": "codex-cli", "codexCliEnabled": true })).await).await;
    assert_eq!(status, StatusCode::FAILED_DEPENDENCY, "{text}");
    assert!(text.contains("AI_CLI_NOT_INSTALLED"));
}
