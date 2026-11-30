//! `codex app-server`: NDJSON JSON-RPC without the `jsonrpc` field.

use super::process::{EnvVars, RunDir, Session};
use super::{
    looks_unauthenticated, process, AuthState, CliError, CliErrorKind, CliModel, CliRuntime,
    DriverProbe, SignInMethod, TurnRequest,
};
use serde_json::{json, Value};
use std::path::Path;
use tokio::time::Instant;

const INITIALIZE_ID: i64 = 1;
const ACCOUNT_ID: i64 = 2;
const THREAD_ID: i64 = 3;
const TURN_ID: i64 = 4;
const INTERRUPT_ID: i64 = 5;
const MODELS_ID: i64 = 6;

/// Features that give the model tools or reach outside the conversation. Set as
/// config overrides, which older builds ignore when they do not know a name.
const DISABLED_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "apps",
    "plugins",
    "remote_plugin",
    "hooks",
    "image_generation",
    "view_image",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "in_app_browser",
    "goals",
    "multi_agent",
    "multi_agent_v2",
    "memories",
    "sleep_tool",
    "tool_suggest",
    "skill_mcp_dependency_install",
];

pub(super) fn args() -> Vec<String> {
    let mut args = vec!["app-server".to_string()];
    let mut config = vec![
        "thread_unload_delay_secs=0".to_string(),
        "web_search=\"disabled\"".to_string(),
        "project_doc_max_bytes=0".to_string(),
        // Sub-agent tools can be enabled by model metadata despite the features.
        "agents.enabled=false".to_string(),
    ];
    config.extend(
        DISABLED_FEATURES
            .iter()
            .map(|feature| format!("features.{feature}=false")),
    );
    for entry in config {
        args.push("-c".to_string());
        args.push(entry);
    }
    args
}

fn env(rt: &CliRuntime) -> Result<EnvVars, CliError> {
    // Codex refuses to start when CODEX_HOME does not exist.
    let codex_home = process::ensure_home_dir(rt, ".codex")?;
    Ok(vec![("CODEX_HOME", codex_home.into_os_string())])
}

/// The refusal for each server-to-client request.
fn refusal(method: &str) -> Option<Value> {
    Some(match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "decision": "decline" })
        }
        "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
        "item/tool/requestUserInput" => json!({ "answers": {} }),
        "mcpServer/elicitation/request" => json!({ "action": "decline" }),
        "item/tool/call" => json!({ "contentItems": [], "success": false }),
        "applyPatchApproval" | "execCommandApproval" => json!({ "decision": "denied" }),
        _ => return None,
    })
}

/// Thread items that mean a tool reached outside the conversation.
///
/// Without an execution environment Codex still offers `apply_patch` (which then
/// fails) and MCP resource tools. Listing resources only returns metadata, so it
/// does not end the turn; reading one does.
fn is_tool_item(item: &Value) -> bool {
    let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or("");
    if field("type") == "mcpToolCall"
        && field("server") == "codex"
        && matches!(
            field("tool"),
            "list_mcp_resources" | "list_mcp_resource_templates"
        )
    {
        return false;
    }
    matches!(
        field("type"),
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "collabAgentToolCall"
            | "webSearch"
            | "imageView"
            | "imageGeneration"
    )
}

#[derive(Default)]
struct Turn {
    cap: usize,
    deltas: String,
    /// `(is_commentary, text)` of each completed agent message.
    messages: Vec<(bool, String)>,
    message_bytes: usize,
    last_error: Option<Value>,
    /// The `turn` object of `turn/completed`.
    completed: Option<Value>,
}

impl Turn {
    fn notification(&mut self, method: &str, params: &Value) -> Result<(), CliError> {
        match method {
            "item/agentMessage/delta" => {
                if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                    if self.deltas.len().saturating_add(delta.len()) > self.cap {
                        return Err(CliError::failed("The CLI exceeded the output limit"));
                    }
                    self.deltas.push_str(delta);
                }
            }
            "item/completed" => {
                let item = params.get("item").unwrap_or(&Value::Null);
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "agentMessage" {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        self.message_bytes = self.message_bytes.saturating_add(text.len());
                        if self.message_bytes > self.cap {
                            return Err(CliError::failed("The CLI exceeded the output limit"));
                        }
                        let commentary =
                            item.get("phase").and_then(Value::as_str) == Some("commentary");
                        if !text.is_empty() {
                            self.messages.push((commentary, text.to_string()));
                        }
                    }
                } else if is_tool_item(item)
                    && !matches!(
                        item.get("status").and_then(Value::as_str),
                        Some("declined" | "failed")
                    )
                {
                    return Err(CliError::failed(
                        "Codex used a tool although tools are disabled; the turn was stopped",
                    ));
                }
            }
            "error" => {
                if params.get("willRetry").and_then(Value::as_bool) != Some(true) {
                    self.last_error = params.get("error").cloned();
                }
            }
            "turn/completed" => {
                self.completed = Some(params.get("turn").cloned().unwrap_or(Value::Null));
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(mut self) -> Result<String, CliError> {
        let turn = self.completed.take().unwrap_or(Value::Null);
        let status = turn.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "completed" {
            let error = turn
                .get("error")
                .filter(|e| !e.is_null())
                .or(self.last_error.as_ref());
            return Err(match error {
                Some(error) => turn_error(error),
                None => CliError::failed(format!("Codex ended the turn with status '{status}'")),
            });
        }
        let only_commentary = self.messages.iter().all(|(commentary, _)| *commentary);
        let text = self
            .messages
            .iter()
            .filter(|(commentary, _)| only_commentary || !commentary)
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(if text.is_empty() { self.deltas } else { text })
    }
}

fn turn_error(error: &Value) -> CliError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string());
    let unauthorized = error
        .get("codexErrorInfo")
        .and_then(Value::as_str)
        .is_some_and(|info| info.eq_ignore_ascii_case("unauthorized"));
    let kind = if unauthorized || looks_unauthenticated(&message) {
        CliErrorKind::NotLoggedIn
    } else {
        CliErrorKind::Failed
    };
    CliError::new(kind, format!("Codex reported an error: {message}"))
}

/// Process one incoming message, refusing anything the server asks of us.
/// Returns the response matching `awaited`, if this message is it.
async fn dispatch(
    session: &mut Session,
    turn: &mut Turn,
    message: Value,
    awaited: Option<i64>,
) -> Result<Option<Value>, CliError> {
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").filter(|id| !id.is_null());
    match (method, id) {
        (Some(method), Some(id)) => {
            let reply = match refusal(method) {
                Some(result) => json!({ "id": id, "result": result }),
                None => json!({
                    "id": id,
                    "error": { "code": -32601, "message": "Not supported by this client" },
                }),
            };
            session.send(&reply).await?;
        }
        (Some(method), None) => {
            turn.notification(method, message.get("params").unwrap_or(&Value::Null))?;
        }
        (None, Some(id)) if awaited.is_some() && id.as_i64() == awaited => {
            return Ok(Some(message));
        }
        _ => {}
    }
    Ok(None)
}

/// Send a request and return its raw response message.
async fn request(
    session: &mut Session,
    turn: &mut Turn,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Value, CliError> {
    session
        .send(&json!({ "id": id, "method": method, "params": params }))
        .await?;
    while let Some(message) = session.next_message().await? {
        if let Some(response) = dispatch(session, turn, message, Some(id)).await? {
            return Ok(response);
        }
    }
    Err(session
        .exit_failure(&format!("Codex ended before answering {method}"))
        .await)
}

fn result_of(method: &str, response: Value) -> Result<Value, CliError> {
    if let Some(error) = response.get("error").filter(|e| !e.is_null()) {
        let mut failure = turn_error(error);
        failure.message = format!("{method} failed. {}", failure.message);
        return Err(failure);
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

async fn handshake(session: &mut Session, turn: &mut Turn) -> Result<(), CliError> {
    let response = request(
        session,
        turn,
        INITIALIZE_ID,
        "initialize",
        json!({
            "clientInfo": {
                "name": "aetherflow",
                "title": "AetherFlow",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": { "experimentalApi": true },
        }),
    )
    .await?;
    result_of("initialize", response)?;
    session.send(&json!({ "method": "initialized" })).await
}

/// Read the sign-in state without ever keeping account identifiers.
async fn account(session: &mut Session, turn: &mut Turn) -> Result<DriverProbe, CliError> {
    let response = request(session, turn, ACCOUNT_ID, "account/read", json!({})).await?;
    let result = result_of("account/read", response)?;
    let method = match result.pointer("/account/type").and_then(Value::as_str) {
        Some("chatgpt" | "chatgptAuthTokens") => Some(SignInMethod::Subscription),
        Some("apiKey") => Some(SignInMethod::ApiKey),
        _ => None,
    };
    let signed_out = result.get("account").is_none_or(Value::is_null)
        && result.get("requiresOpenaiAuth").and_then(Value::as_bool) != Some(false);
    Ok(DriverProbe {
        auth: if signed_out {
            AuthState::LoggedOut
        } else {
            AuthState::LoggedIn
        },
        method,
        models: Vec::new(),
    })
}

pub(super) async fn run(
    rt: &CliRuntime,
    binary: &Path,
    turn_request: &TurnRequest<'_>,
    deadline: Instant,
) -> Result<String, CliError> {
    let run_dir = RunDir::create(rt)?;
    let session = Session::spawn(rt, binary, &args(), &env(rt)?, &run_dir).await?;
    let cwd = run_dir.cwd().to_string_lossy().into_owned();
    let cap = rt.max_output_bytes;
    session
        .run_until(rt, deadline, async |session| {
            converse(session, turn_request, &cwd, cap).await
        })
        .await
}

async fn converse(
    session: &mut Session,
    turn_request: &TurnRequest<'_>,
    cwd: &str,
    cap: usize,
) -> Result<String, CliError> {
    let mut turn = Turn {
        cap,
        ..Turn::default()
    };
    handshake(session, &mut turn).await?;
    if account(session, &mut turn).await?.auth == AuthState::LoggedOut {
        return Err(CliError::new(
            CliErrorKind::NotLoggedIn,
            "Codex is not signed in",
        ));
    }

    let mut params = json!({
        "sandbox": "read-only",
        "approvalPolicy": "never",
        "ephemeral": true,
        "cwd": cwd,
        // No execution environment: removes command and file tools entirely.
        "environments": [],
    });
    if let Some(model) = turn_request.model {
        params["model"] = json!(model);
    }
    if !turn_request.system_prompt.is_empty() {
        params["baseInstructions"] = json!(turn_request.system_prompt);
    }
    let response = request(session, &mut turn, THREAD_ID, "thread/start", params).await?;
    let thread = result_of("thread/start", response)?;
    let thread_id = thread
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failed("Codex did not return a thread id"))?
        .to_string();

    let response = request(
        session,
        &mut turn,
        TURN_ID,
        "turn/start",
        json!({
            "threadId": thread_id,
            "input": [{ "type": "text", "text": turn_request.prompt, "text_elements": [] }],
        }),
    )
    .await?;
    let started = result_of("turn/start", response)?;
    if let Some(turn_id) = started.pointer("/turn/id").and_then(Value::as_str) {
        session.cancel_message = Some(json!({
            "id": INTERRUPT_ID,
            "method": "turn/interrupt",
            "params": { "threadId": thread_id, "turnId": turn_id },
        }));
    }

    while turn.completed.is_none() {
        let Some(message) = session.next_message().await? else {
            if let Some(error) = &turn.last_error {
                return Err(turn_error(error));
            }
            return Err(session
                .exit_failure("Codex ended before the turn completed")
                .await);
        };
        dispatch(session, &mut turn, message, None).await?;
    }
    session.cancel_message = None;
    turn.finish()
}

fn parse_models(result: &Value) -> Vec<CliModel> {
    result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("hidden").and_then(Value::as_bool) != Some(true))
        .filter_map(|m| {
            let id = m
                .get("model")
                .or_else(|| m.get("id"))
                .and_then(Value::as_str)?;
            Some(CliModel {
                id: id.to_string(),
                label: m
                    .get("displayName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_string(),
                default: m.get("isDefault").and_then(Value::as_bool) == Some(true),
            })
        })
        .collect()
}

pub(super) async fn probe(
    rt: &CliRuntime,
    binary: &Path,
    deadline: Instant,
) -> Result<DriverProbe, CliError> {
    let run_dir = RunDir::create(rt)?;
    let session = Session::spawn(rt, binary, &args(), &env(rt)?, &run_dir).await?;
    session
        .run_until(rt, deadline, async |session| {
            let mut turn = Turn::default();
            handshake(session, &mut turn).await?;
            let mut found = account(session, &mut turn).await?;
            // The model list works signed out too; a failure only loses it.
            let response = request(session, &mut turn, MODELS_ID, "model/list", json!({})).await;
            if let Ok(result) = response.and_then(|r| result_of("model/list", r)) {
                found.models = parse_models(&result);
            }
            Ok(found)
        })
        .await
}
