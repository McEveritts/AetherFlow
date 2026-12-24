//! The CLI providers and the model catalog through the HTTP handlers.

use super::audit_tests::init_ai_test_settings;
use super::catalog::StatusQuery;
use super::flowai::run_chat_session;
use super::{
    call_configured_ai, get_ai_catalog, get_ai_providers_status, resolve_provider_settings,
};
use crate::auth::AuthUser;
use af_models::ai_models::AiProvidersStatus;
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
    crate::test_subprocess::remove_dir_at_exit(root.clone());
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
async fn provider_status_keeps_its_wire_format() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    clear_ai_environment();
    let home = install_fake_claude();
    init_ai_test_settings();
    update("UPDATE settings SET claude_cli_enabled = 1 WHERE id = 1");

    let response =
        get_ai_providers_status(Extension(user("admin")), Query(StatusQuery::default())).await;
    let (status, value, text) = body(response).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("person@example.com"));
    let typed: AiProvidersStatus = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap(), value);
    assert_eq!(value["runAs"]["home"], home.to_string_lossy().as_ref());
    assert_eq!(value["providers"].as_array().unwrap().len(), 9);

    let claude = provider(&value, "claude-cli").unwrap();
    assert_eq!(
        claude,
        &json!({
            "id": "claude-cli",
            "kind": "cli",
            "enabled": true,
            "installed": true,
            "binary": claude["binary"],
            "version": "2.1.332",
            "auth": { "state": "logged_in", "method": "subscription", "account": null },
            "loginCommand": claude["loginCommand"],
            "models": claude["models"],
            "error": claude["error"],
            "sandbox": claude["sandbox"],
            "checkedAt": claude["checkedAt"],
        })
    );
    assert!(claude["binary"].is_string() && claude["loginCommand"].is_string());
    let codex = provider(&value, "codex-cli").unwrap();
    assert_eq!(codex["installed"], false);
    assert!(codex["binary"].is_null() && codex["version"].is_null());
    assert!(codex["error"].is_string());
    assert_eq!(
        provider(&value, "anthropic-local").unwrap(),
        &json!({
            "id": "anthropic-local",
            "kind": "local",
            "configured": false,
            "source": "none",
            "reachable": false,
        })
    );
    let openai = provider(&value, "openai").unwrap();
    assert_eq!(
        openai,
        &json!({
            "id": "openai",
            "kind": "cloud",
            "configured": openai["configured"],
            "source": openai["source"],
        })
    );
}
