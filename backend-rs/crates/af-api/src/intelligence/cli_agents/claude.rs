//! Claude Code print mode: NDJSON over stdin and stdout, one turn per process.

use super::process::{self, EnvVars, RunDir, Session};
use super::{
    defuse_file_mentions, looks_unauthenticated, AuthState, CliError, CliErrorKind, CliRuntime,
    DriverProbe, SignInMethod, TurnRequest,
};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
use tokio::time::Instant;

fn env() -> EnvVars {
    [
        // `--tools ""` does not cover `@path` mentions in the prompt: Claude
        // Code reads those files itself. Disabling attachments does.
        "CLAUDE_CODE_DISABLE_ATTACHMENTS",
        "CLAUDE_CODE_DISABLE_FILE_MENTIONS",
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        "DISABLE_AUTOUPDATER",
    ]
    .into_iter()
    .map(|key| (key, OsString::from("1")))
    .collect()
}

fn args(model: Option<&str>, system_prompt_file: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--tools",
        "",
        "--permission-mode",
        "dontAsk",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    if let Some(model) = model {
        args.push("--model".into());
        args.push(model.into());
    }
    if let Some(path) = system_prompt_file {
        args.push("--system-prompt-file".into());
        args.push(path.into());
    }
    args
}

#[derive(Default)]
struct Turn {
    assistant: String,
    deltas: String,
}

impl Turn {
    fn push(target: &mut String, text: &str, cap: usize) -> Result<(), CliError> {
        if target.len().saturating_add(text.len()) > cap {
            return Err(CliError::failed("The CLI exceeded the output limit"));
        }
        target.push_str(text);
        Ok(())
    }

    /// Apply one event; `Ok(Some(result))` ends the turn.
    fn apply(&mut self, event: &Value, cap: usize) -> Result<Option<Value>, CliError> {
        match event.get("type").and_then(Value::as_str) {
            Some("system") if event.get("subtype").and_then(Value::as_str) == Some("init") => {
                // Fail closed if this CLI version ignored the no-tools flags.
                for key in ["tools", "mcp_servers"] {
                    if event
                        .get(key)
                        .and_then(Value::as_array)
                        .is_some_and(|list| !list.is_empty())
                    {
                        return Err(CliError::failed(
                            "Claude Code started with tools enabled; refusing to run. Update the CLI.",
                        ));
                    }
                }
            }
            Some("stream_event") => {
                if event.pointer("/event/delta/type").and_then(Value::as_str) == Some("text_delta")
                {
                    if let Some(text) = event.pointer("/event/delta/text").and_then(Value::as_str) {
                        Self::push(&mut self.deltas, text, cap)?;
                    }
                }
            }
            Some("assistant") => {
                let blocks = event.pointer("/message/content").and_then(Value::as_array);
                for block in blocks.into_iter().flatten() {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                Self::push(&mut self.assistant, text, cap)?;
                            }
                        }
                        Some("tool_use" | "server_tool_use") => {
                            return Err(CliError::failed(
                                "Claude Code attempted to use a tool; the turn was stopped",
                            ));
                        }
                        _ => {}
                    }
                }
            }
            Some("result") => return Ok(Some(event.clone())),
            _ => {}
        }
        Ok(None)
    }

    fn text(self, result: Option<&Value>, cap: usize) -> Result<String, CliError> {
        if !self.assistant.is_empty() {
            return Ok(self.assistant);
        }
        let mut text = String::new();
        if let Some(final_text) = result.and_then(|r| r.get("result")).and_then(Value::as_str) {
            Self::push(&mut text, final_text, cap)?;
        }
        Ok(if text.is_empty() { self.deltas } else { text })
    }
}

pub(super) async fn run(
    rt: &CliRuntime,
    binary: &Path,
    request: &TurnRequest<'_>,
    deadline: Instant,
) -> Result<String, CliError> {
    let run_dir = RunDir::create(rt)?;
    // A file keeps the prompt, which can carry server telemetry, out of the
    // process list and clear of the argument length limit.
    let system_prompt_file = if request.system_prompt.is_empty() {
        None
    } else {
        Some(run_dir.write_file("system-prompt.txt", request.system_prompt)?)
    };
    let session = Session::spawn(
        rt,
        binary,
        &args(request.model, system_prompt_file.as_deref()),
        &env(),
        &run_dir,
    )
    .await?;
    let content = defuse_file_mentions(request.prompt);
    let outcome = session
        .run_until(rt, deadline, async |session| {
            session
                .send(&json!({
                    "type": "user",
                    "message": { "role": "user", "content": content },
                }))
                .await?;
            session.close_stdin();
            converse(session, rt.max_output_bytes).await
        })
        .await;
    match outcome {
        // The error text did not say why; ask the CLI whether it is signed in.
        Err(error) if error.kind == CliErrorKind::Failed => {
            let probe_deadline = deadline.min(Instant::now() + rt.probe_timeout);
            match probe(rt, binary, probe_deadline).await {
                Ok(found) if found.auth == AuthState::LoggedOut => Err(CliError::new(
                    CliErrorKind::NotLoggedIn,
                    "Claude Code is not signed in",
                )),
                _ => Err(error),
            }
        }
        other => other,
    }
}

async fn converse(session: &mut Session, cap: usize) -> Result<String, CliError> {
    let mut turn = Turn::default();
    while let Some(event) = session.next_message().await? {
        let Some(result) = turn.apply(&event, cap)? else {
            continue;
        };
        let status = session.wait(Duration::from_secs(5)).await;
        let is_error = result.get("is_error").and_then(Value::as_bool) == Some(true);
        if is_error || status.is_some_and(|s| !s.success()) {
            let detail = result
                .get("result")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or_else(|| (!turn.assistant.is_empty()).then(|| turn.assistant.clone()))
                .or_else(|| {
                    result
                        .get("subtype")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let stderr = session.stderr_tail().await;
            let message = format!("Claude Code reported an error: {detail}\n{stderr}");
            return Err(
                if looks_unauthenticated(&detail) || looks_unauthenticated(&stderr) {
                    CliError::new(CliErrorKind::NotLoggedIn, message)
                } else {
                    CliError::failed(message)
                },
            );
        }
        return turn.text(Some(&result), cap);
    }
    // No result event: accept the text only if the process succeeded.
    let status = session.wait(Duration::from_secs(5)).await;
    if status.is_some_and(|s| s.success()) {
        let text = turn.text(None, cap)?;
        if !text.is_empty() {
            return Ok(text);
        }
    }
    Err(session
        .exit_failure("Claude Code ended without a result")
        .await)
}

/// The `authMethod` values of `claude auth status`. Third-party clouds and
/// unknown values are left unreported.
fn sign_in_method(auth_method: &str) -> Option<SignInMethod> {
    match auth_method {
        "claude.ai" | "oauth_token" => Some(SignInMethod::Subscription),
        "api_key" | "api_key_helper" => Some(SignInMethod::ApiKey),
        _ => None,
    }
}

/// `claude auth status` prints JSON and exits non-zero when signed out.
pub(super) async fn probe(
    rt: &CliRuntime,
    binary: &Path,
    deadline: Instant,
) -> Result<DriverProbe, CliError> {
    let output = process::run_to_end(rt, binary, &["auth", "status"], &env(), deadline).await?;
    let status = serde_json::from_str::<Value>(output.stdout.trim()).ok();
    let logged_in = status
        .as_ref()
        .and_then(|v| v.get("loggedIn"))
        .and_then(Value::as_bool);
    let Some(logged_in) = logged_in else {
        // Never echo stdout here: it can contain account details.
        return Err(CliError::failed(format!(
            "`claude auth status` returned no sign-in state (success: {}): {}",
            output.success, output.stderr
        )));
    };
    Ok(DriverProbe {
        auth: if logged_in {
            AuthState::LoggedIn
        } else {
            AuthState::LoggedOut
        },
        method: status
            .as_ref()
            .filter(|_| logged_in)
            .and_then(|v| v.get("authMethod"))
            .and_then(Value::as_str)
            .and_then(sign_in_method),
        // Claude Code has no model listing; the shared presets apply.
        models: Vec::new(),
    })
}
