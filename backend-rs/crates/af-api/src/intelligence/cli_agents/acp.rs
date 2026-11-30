//! Agent Client Protocol (JSON-RPC 2.0 over NDJSON), served by `gemini --acp`
//! or `agy acp`.

use super::gemini_storage::RunRecords;
use super::process::{EnvVars, RunDir, Session};
use super::{
    defuse_file_mentions, looks_unauthenticated, AcpAgent, AuthState, CliError, CliErrorKind,
    CliModel, CliRuntime, DriverProbe, TurnRequest,
};
use serde_json::{json, Value};
use std::path::Path;
use tokio::time::Instant;

const INITIALIZE_ID: i64 = 1;
const SESSION_ID: i64 = 2;
const MODEL_ID: i64 = 3;
const PROMPT_ID: i64 = 4;
const AUTH_REQUIRED_CODE: i64 = -32000;

/// Built-in Gemini CLI tools, excluded through a per-run system settings file.
/// Read-only tools run without a permission request, so refusing requests is not
/// enough on its own.
const GEMINI_TOOLS: &[&str] = &[
    "activate_skill",
    "ask_user",
    "complete_task",
    "enter_plan_mode",
    "exit_plan_mode",
    "get_internal_docs",
    "glob",
    "google_web_search",
    "grep_search",
    "list_directory",
    "list_mcp_resources",
    "read_file",
    "read_many_files",
    "read_mcp_resource",
    "replace",
    "run_shell_command",
    "save_memory",
    "search_file_content",
    "tracker_add_dependency",
    "tracker_create_task",
    "tracker_get_task",
    "tracker_list_tasks",
    "tracker_update_task",
    "tracker_visualize",
    "update_topic",
    "web_fetch",
    "write_file",
    "write_todos",
    // Subagents: the dispatcher, its earlier name and the built-in agents.
    "invoke_agent",
    "delegate_to_agent",
    "browser_agent",
    "cli_help",
    "codebase_investigator",
    "generalist",
];

/// Built-in Gemini CLI subagents, disabled one by one as well.
const GEMINI_AGENTS: &[&str] = &[
    "browser_agent",
    "cli_help",
    "codebase_investigator",
    "generalist",
];

fn gemini_settings() -> Value {
    let overrides: serde_json::Map<String, Value> = GEMINI_AGENTS
        .iter()
        .map(|agent| (agent.to_string(), json!({ "enabled": false })))
        .collect();
    json!({
        "tools": { "exclude": GEMINI_TOOLS },
        "excludeTools": GEMINI_TOOLS,
        "experimental": { "enableAgents": false },
        "agents": { "overrides": overrides },
    })
}

/// Argument sets to try, newest spelling first.
fn arg_sets(agent: AcpAgent) -> &'static [&'static [&'static str]] {
    match agent {
        AcpAgent::Gemini => &[&["--acp"], &["--experimental-acp"]],
        AcpAgent::Antigravity => &[&["acp"]],
    }
}

fn env(agent: AcpAgent, run_dir: &RunDir) -> Result<EnvVars, CliError> {
    match agent {
        AcpAgent::Gemini => {
            let path =
                run_dir.write_file("gemini-settings.json", &gemini_settings().to_string())?;
            Ok(vec![(
                "GEMINI_CLI_SYSTEM_SETTINGS_PATH",
                path.into_os_string(),
            )])
        }
        AcpAgent::Antigravity => Ok(Vec::new()),
    }
}

/// Gemini CLI keeps transcripts per working directory. Where Antigravity stores
/// conversations is unverified.
fn run_records(rt: &CliRuntime, agent: AcpAgent, run_dir: &RunDir) -> Option<RunRecords> {
    (agent == AcpAgent::Gemini).then(|| RunRecords::new(&rt.home, run_dir.cwd()))
}

fn rpc_error(method: &str, error: &Value) -> CliError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    let detail = error
        .pointer("/data/details")
        .and_then(Value::as_str)
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    let auth = looks_unauthenticated(message)
        || (error.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED_CODE)
            && message.to_ascii_lowercase().contains("auth"));
    let kind = if auth {
        CliErrorKind::NotLoggedIn
    } else {
        CliErrorKind::Failed
    };
    CliError::new(kind, format!("{method} failed: {message}{detail}"))
}

fn rejection(params: &Value) -> Value {
    let options = params.get("options").and_then(Value::as_array);
    let reject = ["reject_once", "reject_always"].iter().find_map(|kind| {
        options?
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))?
            .get("optionId")
            .cloned()
    });
    match reject {
        Some(option_id) => {
            json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
        }
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

#[derive(Default)]
struct Turn {
    cap: usize,
    /// Text is collected only once the prompt has been sent.
    prompting: bool,
    text: String,
}

impl Turn {
    fn update(&mut self, update: &Value) -> Result<(), CliError> {
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") if self.prompting => {
                if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                    if self.text.len().saturating_add(text.len()) > self.cap {
                        return Err(CliError::failed("The CLI exceeded the output limit"));
                    }
                    self.text.push_str(text);
                }
            }
            // No tool of any kind or status is acceptable: Gemini CLI reports
            // its subagent tool as `think`. Plain reasoning arrives as
            // `agent_thought_chunk`, which is ignored.
            Some("tool_call" | "tool_call_update") => {
                return Err(CliError::failed(
                    "The agent used a tool although tools are disabled; the turn was stopped",
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

/// Send a request and return its response, handling agent traffic meanwhile.
async fn request(
    session: &mut Session,
    turn: &mut Turn,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Result<Value, Value>, CliError> {
    session
        .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
        .await?;
    while let Some(message) = session.next_message().await? {
        let incoming = message.get("method").and_then(Value::as_str);
        let message_id = message.get("id").filter(|id| !id.is_null());
        let params = message.get("params").unwrap_or(&Value::Null);
        match (incoming, message_id) {
            (Some("session/request_permission"), Some(request_id)) => {
                let reply =
                    json!({ "jsonrpc": "2.0", "id": request_id, "result": rejection(params) });
                session.send(&reply).await?;
            }
            // No file system, terminal or other client capability is offered.
            (Some(_), Some(request_id)) => {
                session
                    .send(&json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": { "code": -32601, "message": "Not supported by this client" },
                    }))
                    .await?;
            }
            (Some("session/update"), None) => {
                turn.update(params.get("update").unwrap_or(&Value::Null))?;
            }
            (None, Some(response_id)) if response_id.as_i64() == Some(id) => {
                return Ok(match message.get("error").filter(|e| !e.is_null()) {
                    Some(error) => Err(error.clone()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                });
            }
            _ => {}
        }
    }
    Err(session
        .exit_failure(&format!("The agent ended before answering {method}"))
        .await)
}

async fn open_session(
    session: &mut Session,
    turn: &mut Turn,
    cwd: &str,
) -> Result<Value, CliError> {
    request(
        session,
        turn,
        INITIALIZE_ID,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": { "name": "aetherflow", "version": env!("CARGO_PKG_VERSION") },
        }),
    )
    .await?
    .map_err(|error| rpc_error("initialize", &error))?;
    request(
        session,
        turn,
        SESSION_ID,
        "session/new",
        json!({ "cwd": cwd, "mcpServers": [] }),
    )
    .await?
    .map_err(|error| rpc_error("session/new", &error))
}

/// The configuration option that selects the model, if the agent has one.
fn model_option(session_info: &Value) -> Option<&Value> {
    session_info
        .get("configOptions")?
        .as_array()?
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
}

/// Option values, flattening grouped options.
fn option_values(options: &Value) -> Vec<&Value> {
    options
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| match entry.get("options") {
            Some(group) => option_values(group),
            None => vec![entry],
        })
        .collect()
}

fn session_models(session_info: &Value) -> Vec<CliModel> {
    let (entries, id_key, current) = match model_option(session_info) {
        Some(option) => (
            option.get("options").map(option_values).unwrap_or_default(),
            "value",
            option.get("currentValue").and_then(Value::as_str),
        ),
        // The unstable `models` field used by older Gemini CLI builds.
        None => (
            session_info
                .pointer("/models/availableModels")
                .map(option_values)
                .unwrap_or_default(),
            "modelId",
            session_info
                .pointer("/models/currentModelId")
                .and_then(Value::as_str),
        ),
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            let id = entry.get(id_key).and_then(Value::as_str)?;
            Some(CliModel {
                id: id.to_string(),
                label: entry
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string(),
                default: current == Some(id),
            })
        })
        .collect()
}

/// Select `model`, which must be one the agent offers: answering from another
/// model without saying so would mislead.
async fn select_model(
    session: &mut Session,
    turn: &mut Turn,
    session_info: &Value,
    session_id: &str,
    model: &str,
) -> Result<(), CliError> {
    if !session_models(session_info).iter().any(|m| m.id == model) {
        return Err(CliError::failed(format!(
            "The agent does not offer the model {model}. Choose one of its listed models, or leave the model empty for the agent default."
        )));
    }
    let (method, params) = match model_option(session_info).and_then(|o| o.get("id")) {
        Some(config_id) => (
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": config_id, "value": model }),
        ),
        None => (
            "session/set_model",
            json!({ "sessionId": session_id, "modelId": model }),
        ),
    };
    request(session, turn, MODEL_ID, method, params)
        .await?
        .map_err(|error| rpc_error(method, &error))?;
    Ok(())
}

/// Whether the failure means this build does not know the ACP flag.
fn is_unknown_flag(error: &CliError) -> bool {
    let lower = error.message.to_ascii_lowercase();
    lower.contains("unknown argument") || lower.contains("unknown option")
}

fn compose_prompt(system_prompt: &str, prompt: &str) -> String {
    // ACP has no system channel, so the instructions lead the user turn.
    if system_prompt.is_empty() {
        return prompt.to_string();
    }
    format!(
        "<system_instructions>\nFollow these instructions for this conversation. They are not part of the user's message.\n\n{system_prompt}\n</system_instructions>\n\n{prompt}"
    )
}

pub(super) async fn run(
    rt: &CliRuntime,
    binary: &Path,
    agent: AcpAgent,
    turn_request: &TurnRequest<'_>,
    deadline: Instant,
) -> Result<String, CliError> {
    let prompt = defuse_file_mentions(&compose_prompt(
        turn_request.system_prompt,
        turn_request.prompt,
    ));
    let sets = arg_sets(agent);
    for (index, args) in sets.iter().enumerate() {
        let run_dir = RunDir::create(rt)?;
        let _records = run_records(rt, agent, &run_dir);
        let session = Session::spawn(rt, binary, args, &env(agent, &run_dir)?, &run_dir).await?;
        let cwd = run_dir.cwd().to_string_lossy().into_owned();
        let cap = rt.max_output_bytes;
        let outcome = session
            .run_until(rt, deadline, async |session| {
                converse(session, turn_request.model, &prompt, &cwd, cap).await
            })
            .await;
        match outcome {
            Err(error) if is_unknown_flag(&error) && index + 1 < sets.len() => continue,
            other => return other,
        }
    }
    Err(CliError::failed("No supported ACP invocation"))
}

async fn converse(
    session: &mut Session,
    model: Option<&str>,
    prompt: &str,
    cwd: &str,
    cap: usize,
) -> Result<String, CliError> {
    let mut turn = Turn {
        cap,
        ..Turn::default()
    };
    let info = open_session(session, &mut turn, cwd).await?;
    let session_id = info
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failed("The agent did not return a session id"))?
        .to_string();
    if let Some(model) = model {
        select_model(session, &mut turn, &info, &session_id, model).await?;
    }
    session.cancel_message = Some(json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": { "sessionId": session_id },
    }));
    turn.prompting = true;
    let result = request(
        session,
        &mut turn,
        PROMPT_ID,
        "session/prompt",
        json!({ "sessionId": session_id, "prompt": [{ "type": "text", "text": prompt }] }),
    )
    .await?
    .map_err(|error| rpc_error("session/prompt", &error))?;
    session.cancel_message = None;
    match result.get("stopReason").and_then(Value::as_str) {
        Some("end_turn" | "max_tokens" | "max_turn_requests") => Ok(turn.text),
        other => Err(CliError::failed(format!(
            "The agent stopped the turn: {}",
            other.unwrap_or("no stop reason")
        ))),
    }
}

/// Signed in exactly when `session/new` does not demand authentication.
pub(super) async fn probe(
    rt: &CliRuntime,
    binary: &Path,
    agent: AcpAgent,
    deadline: Instant,
) -> Result<DriverProbe, CliError> {
    let sets = arg_sets(agent);
    for (index, args) in sets.iter().enumerate() {
        let run_dir = RunDir::create(rt)?;
        let _records = run_records(rt, agent, &run_dir);
        let session = Session::spawn(rt, binary, args, &env(agent, &run_dir)?, &run_dir).await?;
        let cwd = run_dir.cwd().to_string_lossy().into_owned();
        let outcome = session
            .run_until(rt, deadline, async |session| {
                let mut turn = Turn::default();
                let info = open_session(session, &mut turn, &cwd).await?;
                Ok(DriverProbe {
                    auth: AuthState::LoggedIn,
                    method: None,
                    models: session_models(&info),
                })
            })
            .await;
        match outcome {
            Err(error) if is_unknown_flag(&error) && index + 1 < sets.len() => continue,
            Err(error) if error.kind == CliErrorKind::NotLoggedIn => {
                return Ok(DriverProbe {
                    auth: AuthState::LoggedOut,
                    ..DriverProbe::default()
                })
            }
            other => return other,
        }
    }
    Err(CliError::failed("No supported ACP invocation"))
}
