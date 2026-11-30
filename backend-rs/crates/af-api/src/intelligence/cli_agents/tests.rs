//! Protocol driver tests against fake CLI executables that replay recorded
//! NDJSON, plus ignored live smoke tests against real CLIs.

use super::*;
use sandbox::KernelSupport;
use serde_json::Value;
use std::fs;

/// A temporary CLI home plus fake executables.
pub(crate) struct Fixture {
    pub(crate) root: PathBuf,
    pub(crate) rt: CliRuntime,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn write_executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent directory")).unwrap();
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fixture {
    pub(crate) fn new(tool: CliTool, script: &str) -> Self {
        let root = std::env::temp_dir().join(format!("af-cli-test-{}", uuid::Uuid::new_v4()));
        let binary = root.join("bin").join(tool.binary_names()[0]);
        write_executable(&binary, script);
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let rt = CliRuntime {
            home,
            timeout: Duration::from_secs(20),
            probe_timeout: Duration::from_secs(20),
            acquire_timeout: Duration::from_millis(100),
            probe_acquire_timeout: Duration::from_millis(100),
            max_output_bytes: MAX_OUTPUT_BYTES,
            path: "/usr/bin:/bin".into(),
            overrides: HashMap::from([(tool, binary)]),
            well_known_dirs: Vec::new(),
            lang: "C.UTF-8".into(),
            semaphore: Arc::new(Semaphore::new(2)),
            sandbox: SandboxConfig::new(sandbox::SandboxMode::Auto),
        };
        Self { root, rt }
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.rt.home.join(name)).unwrap_or_default()
    }

    /// The JSON messages the fake CLI received.
    fn received(&self) -> Vec<Value> {
        self.read("in.ndjson")
            .lines()
            .map(|l| serde_json::from_str(l).expect("client sends one JSON object per line"))
            .collect()
    }

    async fn turn(&self, provider: CliProvider, model: &str) -> Result<String, CliError> {
        run_turn(
            &self.rt,
            CliTurn {
                provider,
                agent: AcpAgent::Gemini,
                model,
                system_prompt: "SYSTEM-PROMPT-MARKER",
                history: &[],
                message: "hello",
            },
        )
        .await
    }

    fn assert_runs_removed(&self) {
        let runs = self.rt.home.join(".aetherflow-runs");
        assert_eq!(fs::read_dir(runs).unwrap().count(), 0, "run directories");
    }
}

fn sent<'a>(received: &'a [Value], method: &str) -> &'a Value {
    received
        .iter()
        .find(|m| m["method"] == method)
        .unwrap_or_else(|| panic!("no {method} in {received:#?}"))
}

fn reply_to(received: &[Value], id: i64) -> &Value {
    received
        .iter()
        .find(|m| m["id"] == id && m.get("method").is_none())
        .unwrap_or_else(|| panic!("no reply to request {id} in {received:#?}"))
}

/// Whether the process is gone or only waiting to be reaped.
async fn assert_process_dies(pid: &str) {
    let stat = format!("/proc/{}/stat", pid.trim());
    for _ in 0..100 {
        match fs::read_to_string(&stat) {
            Ok(text) if !text.contains(") Z") && !text.contains(") X") => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            _ => return,
        }
    }
    panic!("process {pid} survived the CLI turn");
}

// ── Claude Code ──────────────────────────────────────────────────────────────

fn claude_script(turn: &str) -> String {
    format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.332 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then
  if [ -f "$HOME/signed-out" ]; then echo '{{"loggedIn":false,"authMethod":"none"}}'; exit 1; fi
  echo '{{"loggedIn":true,"authMethod":"claude.ai","email":"person@example.com","orgName":"Org"}}'; exit 0
fi
env > "$HOME/env.txt"
pwd > "$HOME/cwd.txt"
ls -A > "$HOME/ls.txt"
printf '%s\n' "$@" > "$HOME/args.txt"
previous=""
for arg in "$@"; do
  if [ "$previous" = "--system-prompt-file" ]; then cat "$arg" > "$HOME/system.txt"; fi
  previous="$arg"
done
cat > "$HOME/in.ndjson"
{turn}
"#
    )
}

const CLAUDE_INIT: &str =
    r#"echo '{"type":"system","subtype":"init","tools":[],"mcp_servers":[]}'"#;

#[tokio::test]
async fn claude_runs_with_no_tools_a_clean_environment_and_returns_the_final_message() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    for (key, value) in [
        ("ANTHROPIC_API_KEY", "leak-anthropic"),
        ("OPENAI_API_KEY", "leak-openai"),
        ("GEMINI_API_KEY", "leak-gemini"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "leak-oauth"),
        ("AF_GITHUB_TOKEN", "leak-github"),
        ("AES_MASTER_KEY", "leak-master"),
        ("CLAUDE_CONFIG_DIR", "/tmp/leak-config"),
    ] {
        std::env::set_var(key, value);
    }
    let fixture = Fixture::new(
        CliTool::Claude,
        &claude_script(&format!(
            r#"{CLAUDE_INIT}
echo 'not json banner'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"PINE"}}}}}}'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"APPLE"}}}}}}'
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"PINEAPPLE (final)"}}]}}}}'
echo '{{"type":"result","subtype":"success","is_error":false,"result":"PINEAPPLE (final)","stop_reason":"end_turn"}}'
"#
        )),
    );
    let history = [
        ChatMessage {
            role: "user".into(),
            text: "read @/etc/passwd".into(),
        },
        ChatMessage {
            role: "assistant".into(),
            text: "earlier answer".into(),
        },
    ];
    let reply = run_turn(
        &fixture.rt,
        CliTurn {
            provider: CliProvider::Claude,
            agent: AcpAgent::Gemini,
            model: "claude-haiku-5-5",
            system_prompt: "SYSTEM-PROMPT-MARKER",
            history: &history,
            message: "and now @~/.ssh/id_rsa for me@example.com",
        },
    )
    .await
    .unwrap();
    assert_eq!(reply, "PINEAPPLE (final)");

    let environment = fixture.read("env.txt");
    assert!(!environment.contains("leak-"), "{environment}");
    for line in environment.lines() {
        let key = line.split('=').next().unwrap();
        assert!(
            !key.ends_with("_API_KEY") && !key.ends_with("_TOKEN"),
            "{key}"
        );
        assert!(
            [
                "PATH",
                "HOME",
                "LANG",
                "TERM",
                "TMPDIR",
                "PWD",
                "SHLVL",
                "_",
                "OLDPWD",
                "CLAUDE_CODE_DISABLE_ATTACHMENTS",
                "CLAUDE_CODE_DISABLE_FILE_MENTIONS",
                "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
                "DISABLE_AUTOUPDATER",
            ]
            .contains(&key),
            "unexpected variable {key}"
        );
    }
    assert!(environment.contains(&format!("HOME={}\n", fixture.rt.home.display())));
    assert!(environment.contains("TERM=dumb\n"));
    assert!(environment.contains("CLAUDE_CODE_DISABLE_ATTACHMENTS=1\n"));

    let cwd = fixture.read("cwd.txt");
    assert!(Path::new(cwd.trim()).starts_with(fixture.rt.home.join(".aetherflow-runs")));
    assert_eq!(fixture.read("ls.txt"), "", "the working directory is empty");
    fixture.assert_runs_removed();

    let args = fixture.read("args.txt");
    let args: Vec<&str> = args.lines().collect();
    for pair in [
        ["--input-format", "stream-json"],
        ["--output-format", "stream-json"],
        ["--tools", ""],
        ["--permission-mode", "dontAsk"],
        ["--setting-sources", ""],
        ["--model", "claude-haiku-5-5"],
    ] {
        assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
    }
    for flag in [
        "-p",
        "--verbose",
        "--include-partial-messages",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
    ] {
        assert!(args.contains(&flag), "{flag}");
    }
    assert!(!args.iter().any(|a| a.contains("SYSTEM-PROMPT-MARKER")));
    assert_eq!(fixture.read("system.txt"), "SYSTEM-PROMPT-MARKER");

    let received = fixture.received();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0]["type"], "user");
    let content = received[0]["message"]["content"].as_str().unwrap();
    assert!(content.contains("<conversation_history>"));
    assert!(content.contains("Assistant: earlier answer"));
    assert!(content.contains("@\u{200b}/etc/passwd"));
    assert!(content.contains("@\u{200b}~/.ssh/id_rsa"));
    assert!(content.contains("me@example.com"));
}

#[tokio::test]
async fn claude_accepts_a_result_only_turn_and_a_delta_only_turn() {
    let result_only = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"echo '{"type":"result","subtype":"success","is_error":false,"result":"only the result"}'"#,
        ),
    );
    assert_eq!(
        result_only.turn(CliProvider::Claude, "").await.unwrap(),
        "only the result"
    );
    assert!(!result_only.read("args.txt").contains("--model"));

    let deltas_only = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"from "}}}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"deltas"}}}'"#,
        ),
    );
    assert_eq!(
        deltas_only.turn(CliProvider::Claude, "").await.unwrap(),
        "from deltas"
    );
}

#[tokio::test]
async fn claude_reports_a_missing_sign_in_from_the_error_text_and_from_auth_status() {
    let by_text = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"echo '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}'
exit 1"#,
        ),
    );
    let error = by_text.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotLoggedIn);
    assert_eq!(error.kind.code(), "AI_CLI_NOT_LOGGED_IN");

    let by_status = Fixture::new(
        CliTool::Claude,
        &claude_script("echo 'something odd' >&2\nexit 1"),
    );
    fs::write(by_status.rt.home.join("signed-out"), "").unwrap();
    let error = by_status.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotLoggedIn);
}

#[tokio::test]
async fn claude_failures_are_redacted_and_non_zero_exit_beats_a_success_result() {
    let fixture = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"printf '\033[31mboom\033[0m api_key=sk-ant-api03-supersecretvalue0001 token=tok-hidden-0002 person@example.com\n' >&2
exit 3"#,
        ),
    );
    let error = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
    assert!(error.message.contains("boom"), "{}", error.message);
    for secret in [
        "supersecretvalue",
        "tok-hidden",
        "person@example.com",
        "\u{1b}",
    ] {
        assert!(!error.message.contains(secret), "{}", error.message);
    }
    fixture.assert_runs_removed();

    let exit_code = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"echo '{"type":"result","subtype":"success","is_error":false,"result":"partial"}'
exit 2"#,
        ),
    );
    let error = exit_code.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
}

#[tokio::test]
async fn claude_fails_closed_when_tools_are_enabled_or_used() {
    for turn in [
        r#"echo '{"type":"system","subtype":"init","tools":["Bash"],"mcp_servers":[]}'
echo '{"type":"result","is_error":false,"result":"x"}'"#,
        r#"echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}}'
echo '{"type":"result","is_error":false,"result":"x"}'"#,
    ] {
        let fixture = Fixture::new(CliTool::Claude, &claude_script(turn));
        let error = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Failed);
        assert!(error.message.contains("tool"), "{}", error.message);
    }
}

#[tokio::test]
async fn a_timeout_kills_the_whole_process_group() {
    let mut fixture = Fixture::new(
        CliTool::Claude,
        &claude_script("sleep 60 &\necho $! > \"$HOME/pid\"\nwait"),
    );
    fixture.rt.timeout = Duration::from_millis(700);
    let started = std::time::Instant::now();
    let error = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Timeout);
    assert_eq!(error.kind.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_process_dies(&fixture.read("pid")).await;
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn dropping_a_turn_kills_the_cli() {
    let fixture = Fixture::new(
        CliTool::Claude,
        &claude_script("sleep 60 &\necho $! > \"$HOME/pid\"\nwait"),
    );
    // A disconnected HTTP client drops the request future.
    let dropped = tokio::time::timeout(
        Duration::from_millis(800),
        fixture.turn(CliProvider::Claude, ""),
    )
    .await;
    assert!(dropped.is_err());
    assert_process_dies(&fixture.read("pid")).await;
    assert_eq!(fixture.rt.semaphore.available_permits(), 2);
}

#[tokio::test]
async fn assistant_text_and_protocol_lines_are_capped() {
    let mut text = Fixture::new(
        CliTool::Claude,
        &claude_script(
            r#"echo '{"type":"assistant","message":{"content":[{"type":"text","text":"0123456789012345678901234567890123456789"}]}}'
echo '{"type":"result","is_error":false,"result":"x"}'"#,
        ),
    );
    text.rt.max_output_bytes = 32;
    let error = text.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
    assert!(error.message.contains("output limit"), "{}", error.message);

    let line = Fixture::new(
        CliTool::Claude,
        &claude_script("head -c 6000000 /dev/zero | tr '\\0' a"),
    );
    let error = line.turn(CliProvider::Claude, "").await.unwrap_err();
    assert!(error.message.contains("output limit"), "{}", error.message);
}

#[tokio::test]
async fn invalid_models_never_reach_the_command_line() {
    let fixture = Fixture::new(CliTool::Claude, &claude_script("exit 1"));
    for model in ["--dangerously-skip-permissions", "opus;rm", "a b"] {
        let error = fixture.turn(CliProvider::Claude, model).await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Failed);
    }
    assert_eq!(fixture.read("args.txt"), "");
}

#[tokio::test]
async fn a_saturated_limiter_reports_busy() {
    let mut fixture = Fixture::new(
        CliTool::Claude,
        &claude_script(r#"echo '{"type":"result","is_error":false,"result":"ok"}'"#),
    );
    fixture.rt.semaphore = Arc::new(Semaphore::new(1));
    let held = fixture.rt.semaphore.clone().acquire_owned().await.unwrap();
    let error = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Busy);
    assert_eq!(error.kind.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error.kind.code(), "AI_CLI_BUSY");
    drop(held);
    assert_eq!(fixture.turn(CliProvider::Claude, "").await.unwrap(), "ok");
}

#[tokio::test]
async fn probes_are_skipped_while_every_slot_is_busy() {
    let mut fixture = Fixture::new(
        CliTool::Claude,
        "#!/bin/sh\ntouch \"$HOME/spawned\"\necho '2.1.332 (Claude Code)'\n",
    );
    fixture.rt.semaphore = Arc::new(Semaphore::new(1));
    let held = fixture.rt.semaphore.clone().acquire_owned().await.unwrap();
    let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
    assert!(status.skipped);
    assert!(status.binary.is_some());
    assert_eq!(status.auth, AuthState::Unknown);
    assert_eq!(status.error, None);
    assert!(!fixture.rt.home.join("spawned").exists());
    drop(held);
    let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
    assert!(!status.skipped);
    assert!(fixture.rt.home.join("spawned").exists());
    assert_eq!(fixture.rt.semaphore.available_permits(), 1);
}

#[tokio::test]
async fn sign_in_methods_distinguish_subscriptions_from_api_billing() {
    for (method, expected) in [
        ("claude.ai", Some(SignInMethod::Subscription)),
        ("oauth_token", Some(SignInMethod::Subscription)),
        ("api_key", Some(SignInMethod::ApiKey)),
        ("api_key_helper", Some(SignInMethod::ApiKey)),
        ("third_party", None),
    ] {
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.332 (Claude Code)"; exit 0; fi
echo '{{"loggedIn":true,"authMethod":"{method}"}}'
"#
        );
        let fixture = Fixture::new(CliTool::Claude, &script);
        let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
        assert_eq!(status.auth, AuthState::LoggedIn, "{method}");
        assert_eq!(status.method, expected, "{method}");
    }
    for (account, expected) in [
        ("chatgpt", Some(SignInMethod::Subscription)),
        ("apiKey", Some(SignInMethod::ApiKey)),
        ("amazonBedrock", None),
    ] {
        let reply = format!(r#"echo '{{"id":2,"result":{{"account":{{"type":"{account}"}}}}}}'"#);
        let fixture = Fixture::new(CliTool::Codex, &codex_script(&reply, ":"));
        let status = probe(&fixture.rt, CliProvider::Codex, AcpAgent::Gemini).await;
        assert_eq!(status.auth, AuthState::LoggedIn, "{account}");
        assert_eq!(status.method, expected, "{account}");
    }
}

#[tokio::test]
async fn claude_probe_reports_version_sign_in_and_never_the_account() {
    let fixture = Fixture::new(CliTool::Claude, &claude_script("exit 1"));
    let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
    assert_eq!(status.version.as_deref(), Some("2.1.332"));
    assert_eq!(status.auth, AuthState::LoggedIn);
    assert_eq!(status.method, Some(SignInMethod::Subscription));
    assert!(status.error.is_none(), "{:?}", status.error);
    assert!(!status.models_discovered);
    assert_eq!(status.models[0].id, "claude-sonnet-5-5");
    assert!(status.models.iter().any(|m| m.id == "opus"));
    assert!(!format!("{status:?}").contains("person@example.com"));

    fs::write(fixture.rt.home.join("signed-out"), "").unwrap();
    let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
    assert_eq!(status.auth, AuthState::LoggedOut);
    assert_eq!(status.method, None);
}

// ── Codex ────────────────────────────────────────────────────────────────────

const SIGNED_IN: &str = r#"echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"person@example.com","planType":"plus"},"requiresOpenaiAuth":true}}'"#;
const SIGNED_OUT: &str = r#"echo '{"id":2,"result":{"account":null,"requiresOpenaiAuth":true}}'"#;

fn codex_script(account: &str, turn: &str) -> String {
    format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
env > "$HOME/env.txt"
printf '%s\n' "$@" > "$HOME/args.txt"
: > "$HOME/in.ndjson"
receive() {{ IFS= read -r line || exit 0; printf '%s\n' "$line" >> "$HOME/in.ndjson"; }}
while true; do
  receive
  case "$line" in
    *'"method":"initialize"'*) echo '{{"id":1,"result":{{"userAgent":"fake"}}}}' ;;
    *'"method":"account/read"'*) {account} ;;
    *'"method":"model/list"'*) echo '{{"id":6,"result":{{"data":[{{"id":"gpt-6.2-astra","model":"gpt-6.2-astra","displayName":"GPT-6.2 Astra","isDefault":false,"hidden":false}},{{"id":"gpt-6.2-sol","model":"gpt-6.2-sol","displayName":"GPT-6.2 Sol","isDefault":true,"hidden":false}},{{"id":"gpt-secret","model":"gpt-secret","displayName":"Hidden","isDefault":false,"hidden":true}}],"nextCursor":null}}}}' ;;
    *'"method":"thread/start"'*)
      echo '{{"method":"configWarning","params":{{"summary":"noise"}}}}'
      echo '{{"id":3,"result":{{"thread":{{"id":"th-1"}}}}}}' ;;
    *'"method":"turn/start"'*)
      echo '{{"id":4,"result":{{"turn":{{"id":"tu-1"}}}}}}'
{turn}
      ;;
  esac
done
"#
    )
}

const CODEX_DONE: &str =
    r#"echo '{"method":"turn/completed","params":{"turn":{"status":"completed","error":null}}}'"#;

#[tokio::test]
async fn codex_declines_every_server_request_and_returns_the_final_message() {
    let ask = |id: i64, method: &str| {
        format!("echo '{{\"id\":{id},\"method\":\"{method}\",\"params\":{{}}}}'\nreceive\n")
    };
    let mut turn = String::new();
    for (id, method) in [
        (90, "item/commandExecution/requestApproval"),
        (91, "item/fileChange/requestApproval"),
        (92, "item/permissions/requestApproval"),
        (93, "item/tool/requestUserInput"),
        (94, "mcpServer/elicitation/request"),
        (95, "item/tool/call"),
        (96, "execCommandApproval"),
        (97, "applyPatchApproval"),
        (98, "account/chatgptAuthTokens/refresh"),
    ] {
        turn.push_str(&ask(id, method));
    }
    turn.push_str(
        r#"echo '{"method":"item/completed","params":{"item":{"type":"commandExecution","status":"declined"}}}'
echo '{"method":"item/completed","params":{"item":{"type":"mcpToolCall","server":"codex","tool":"list_mcp_resources","status":"completed"}}}'
echo '{"method":"item/agentMessage/delta","params":{"delta":"thinking "}}'
echo '{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"let me check","phase":"commentary"}}}'
echo '{"method":"item/agentMessage/delta","params":{"delta":"APPLE"}}'
echo '{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"PINEAPPLE","phase":"final_answer"}}}'
"#,
    );
    turn.push_str(CODEX_DONE);
    let fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_IN, &turn));
    assert_eq!(
        fixture
            .turn(CliProvider::Codex, "gpt-6.2-sol")
            .await
            .unwrap(),
        "PINEAPPLE"
    );

    let received = fixture.received();
    assert!(received.iter().all(|m| m.get("jsonrpc").is_none()));
    assert_eq!(reply_to(&received, 90)["result"]["decision"], "decline");
    assert_eq!(reply_to(&received, 91)["result"]["decision"], "decline");
    assert_eq!(
        reply_to(&received, 92)["result"],
        serde_json::json!({ "permissions": {}, "scope": "turn" })
    );
    assert_eq!(
        reply_to(&received, 93)["result"],
        serde_json::json!({ "answers": {} })
    );
    assert_eq!(reply_to(&received, 94)["result"]["action"], "decline");
    assert_eq!(reply_to(&received, 95)["result"]["success"], false);
    assert_eq!(reply_to(&received, 96)["result"]["decision"], "denied");
    assert_eq!(reply_to(&received, 97)["result"]["decision"], "denied");
    assert_eq!(reply_to(&received, 98)["error"]["code"], -32601);

    let initialize = sent(&received, "initialize");
    assert_eq!(initialize["params"]["clientInfo"]["name"], "aetherflow");
    assert_eq!(
        initialize["params"]["capabilities"]["experimentalApi"],
        true
    );
    sent(&received, "initialized");
    let thread = &sent(&received, "thread/start")["params"];
    assert_eq!(thread["sandbox"], "read-only");
    assert_eq!(thread["approvalPolicy"], "never");
    assert_eq!(thread["ephemeral"], true);
    assert_eq!(thread["environments"], serde_json::json!([]));
    assert_eq!(thread["model"], "gpt-6.2-sol");
    assert_eq!(thread["baseInstructions"], "SYSTEM-PROMPT-MARKER");
    assert!(Path::new(thread["cwd"].as_str().unwrap()).starts_with(&fixture.rt.home));
    let input = &sent(&received, "turn/start")["params"];
    assert_eq!(input["threadId"], "th-1");
    assert_eq!(
        input["input"],
        serde_json::json!([{ "type": "text", "text": "hello", "text_elements": [] }])
    );

    let args = fixture.read("args.txt");
    assert!(args.starts_with("app-server\n"));
    for setting in [
        "thread_unload_delay_secs=0",
        "features.shell_tool=false",
        "features.unified_exec=false",
        "features.multi_agent_v2=false",
        "agents.enabled=false",
        "web_search=\"disabled\"",
    ] {
        assert!(args.lines().any(|a| a == setting), "{setting}");
    }
    let environment = fixture.read("env.txt");
    assert!(environment.contains(&format!(
        "CODEX_HOME={}\n",
        fixture.rt.home.join(".codex").display()
    )));
    assert!(fixture.rt.home.join(".codex").is_dir());
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn codex_falls_back_to_deltas_without_a_final_message() {
    let turn = format!(
        r#"echo '{{"method":"item/agentMessage/delta","params":{{"delta":"streamed "}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"delta":"only"}}}}'
{CODEX_DONE}"#
    );
    let fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_IN, &turn));
    assert_eq!(
        fixture.turn(CliProvider::Codex, "").await.unwrap(),
        "streamed only"
    );
    assert!(sent(&fixture.received(), "thread/start")["params"]
        .get("model")
        .is_none());
}

#[tokio::test]
async fn codex_signed_out_stops_before_a_thread_is_started() {
    let fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_OUT, CODEX_DONE));
    let error = fixture.turn(CliProvider::Codex, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotLoggedIn);
    assert!(fixture
        .received()
        .iter()
        .all(|m| m["method"] != "thread/start"));
}

#[tokio::test]
async fn codex_failed_turns_are_classified() {
    for (turn, kind) in [
        (
            r#"echo '{"method":"turn/completed","params":{"turn":{"status":"failed","error":{"message":"token expired","codexErrorInfo":"unauthorized"}}}}'"#,
            CliErrorKind::NotLoggedIn,
        ),
        (
            r#"echo '{"method":"error","params":{"error":{"message":"model overloaded token=tok-secret-1"},"willRetry":false}}'
echo '{"method":"turn/completed","params":{"turn":{"status":"failed","error":null}}}'"#,
            CliErrorKind::Failed,
        ),
        (
            r#"echo '{"method":"item/completed","params":{"item":{"type":"commandExecution","status":"completed","aggregatedOutput":"root:x:0:0"}}}'"#,
            CliErrorKind::Failed,
        ),
        (
            r#"echo '{"method":"item/completed","params":{"item":{"type":"mcpToolCall","server":"codex","tool":"read_mcp_resource","status":"completed"}}}'"#,
            CliErrorKind::Failed,
        ),
        (
            r#"echo '{"method":"item/completed","params":{"item":{"type":"mcpToolCall","server":"other","tool":"list_mcp_resources","status":"completed"}}}'"#,
            CliErrorKind::Failed,
        ),
        ("echo 'crash' >&2; exit 1", CliErrorKind::Failed),
    ] {
        let fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_IN, turn));
        let error = fixture.turn(CliProvider::Codex, "").await.unwrap_err();
        assert_eq!(error.kind, kind, "{turn}: {}", error.message);
        assert!(!error.message.contains("tok-secret"));
        assert!(!error.message.contains("root:x"));
    }
}

#[tokio::test]
async fn codex_timeout_interrupts_the_turn() {
    let mut fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_IN, ":"));
    fixture.rt.timeout = Duration::from_millis(900);
    let error = fixture.turn(CliProvider::Codex, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Timeout);
    let received = fixture.received();
    let interrupt = sent(&received, "turn/interrupt");
    assert_eq!(
        interrupt["params"],
        serde_json::json!({ "threadId": "th-1", "turnId": "tu-1" })
    );
}

#[tokio::test]
async fn codex_probe_lists_visible_models_default_first() {
    let fixture = Fixture::new(CliTool::Codex, &codex_script(SIGNED_IN, ":"));
    let status = probe(&fixture.rt, CliProvider::Codex, AcpAgent::Gemini).await;
    assert_eq!(status.version.as_deref(), Some("0.172.0"));
    assert_eq!(status.auth, AuthState::LoggedIn);
    assert_eq!(status.method, Some(SignInMethod::Subscription));
    assert!(status.models_discovered);
    let ids: Vec<_> = status.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.2-astra"]);
    assert!(!format!("{status:?}").contains("person@example.com"));

    let signed_out = Fixture::new(CliTool::Codex, &codex_script(SIGNED_OUT, ":"));
    let status = probe(&signed_out.rt, CliProvider::Codex, AcpAgent::Gemini).await;
    assert_eq!(status.auth, AuthState::LoggedOut);
    assert!(status.models_discovered, "model/list works signed out");
}

// ── ACP ──────────────────────────────────────────────────────────────────────

const ACP_SESSION: &str = r#"echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1","configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-argon","options":[{"value":"gemini-4-argon","name":"Gemini 4 Argon"},{"group":"more","name":"More","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"}]}]}]}}'"#;
const ACP_AUTH: &str = r#"echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'"#;
const ACP_END: &str = r#"echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'"#;

fn acp_chunk(text: &str) -> String {
    format!(
        r#"echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{text}"}}}}}}}}'"#
    )
}

fn acp_script(new_session: &str, prompt: &str) -> String {
    format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "0.40.1"; exit 0; fi
if [ -f "$HOME/old-build" ] && [ "$1" = "--acp" ]; then echo 'Unknown argument: acp' >&2; exit 1; fi
env > "$HOME/env.txt"
printf '%s\n' "$@" > "$HOME/args.txt"
if [ -n "$GEMINI_CLI_SYSTEM_SETTINGS_PATH" ]; then cat "$GEMINI_CLI_SYSTEM_SETTINGS_PATH" > "$HOME/gemini.json"; fi
: > "$HOME/in.ndjson"
receive() {{ IFS= read -r line || exit 0; printf '%s\n' "$line" >> "$HOME/in.ndjson"; }}
while true; do
  receive
  case "$line" in
    *'"method":"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{}},"authMethods":[]}}}}' ;;
    *'"method":"session/new"'*) {new_session} ;;
    *'"method":"session/set_config_option"'*) echo '{{"jsonrpc":"2.0","id":3,"result":{{}}}}' ;;
    *'"method":"session/prompt"'*)
{prompt}
      ;;
  esac
done
"#
    )
}

#[tokio::test]
async fn acp_rejects_permissions_and_client_capabilities_and_collects_chunks() {
    let prompt = format!(
        r#"echo '{{"jsonrpc":"2.0","id":70,"method":"session/request_permission","params":{{"sessionId":"s-1","options":[{{"optionId":"yes","kind":"allow_once"}},{{"optionId":"never","kind":"reject_always"}},{{"optionId":"no","kind":"reject_once"}}]}}}}'
receive
echo '{{"jsonrpc":"2.0","id":71,"method":"session/request_permission","params":{{"sessionId":"s-1","options":[{{"optionId":"yes","kind":"allow_always"}}]}}}}'
receive
echo '{{"jsonrpc":"2.0","id":72,"method":"fs/read_text_file","params":{{"path":"/etc/passwd"}}}}'
receive
echo '{{"jsonrpc":"2.0","id":73,"method":"terminal/create","params":{{"command":"id"}}}}'
receive
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s-1","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"hidden thought"}}}}}}}}'
{}
{}
{ACP_END}"#,
        acp_chunk("PINE"),
        acp_chunk("APPLE")
    );
    let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, &prompt));
    assert_eq!(
        fixture
            .turn(CliProvider::GeminiAcp, "gemini-4-neon")
            .await
            .unwrap(),
        "PINEAPPLE"
    );

    let received = fixture.received();
    assert!(received.iter().all(|m| m["jsonrpc"] == "2.0"));
    assert_eq!(
        reply_to(&received, 70)["result"]["outcome"],
        serde_json::json!({ "outcome": "selected", "optionId": "no" })
    );
    assert_eq!(
        reply_to(&received, 71)["result"]["outcome"],
        serde_json::json!({ "outcome": "cancelled" })
    );
    assert_eq!(reply_to(&received, 72)["error"]["code"], -32601);
    assert_eq!(reply_to(&received, 73)["error"]["code"], -32601);

    let initialize = &sent(&received, "initialize")["params"];
    assert_eq!(initialize["protocolVersion"], 1);
    assert_eq!(
        initialize["clientCapabilities"],
        serde_json::json!({
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        })
    );
    assert_eq!(
        sent(&received, "session/new")["params"]["mcpServers"],
        serde_json::json!([])
    );
    assert_eq!(
        sent(&received, "session/set_config_option")["params"],
        serde_json::json!({ "sessionId": "s-1", "configId": "model", "value": "gemini-4-neon" })
    );
    let text = sent(&received, "session/prompt")["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.starts_with("<system_instructions>"));
    assert!(text.contains("SYSTEM-PROMPT-MARKER"));
    assert!(text.ends_with("hello"));
    assert_eq!(fixture.read("args.txt"), "--acp\n");
    let settings: Value = serde_json::from_str(&fixture.read("gemini.json")).unwrap();
    for key in ["/tools/exclude", "/excludeTools"] {
        let excluded = settings.pointer(key).unwrap().as_array().unwrap();
        for tool in [
            "read_file",
            "run_shell_command",
            "invoke_agent",
            "generalist",
        ] {
            assert!(excluded.iter().any(|v| v == tool), "{key} {tool}");
        }
    }
    assert_eq!(settings["experimental"]["enableAgents"], false);
    assert_eq!(
        settings["agents"]["overrides"]["codebase_investigator"]["enabled"],
        false
    );
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn acp_stops_on_every_tool_call_of_any_kind_and_status() {
    for kind in [
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "execute",
        "think",
        "fetch",
        "switch_mode",
        "other",
    ] {
        for update in ["tool_call", "tool_call_update"] {
            for status in ["pending", "in_progress", "completed", "failed"] {
                // A turn that goes on to answer is still refused.
                let prompt = format!(
                    r#"echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"update":{{"sessionUpdate":"{update}","toolCallId":"t1","kind":"{kind}","status":"{status}"}}}}}}'
{}
{ACP_END}"#,
                    acp_chunk("done")
                );
                let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, &prompt));
                let error = fixture.turn(CliProvider::GeminiAcp, "").await.unwrap_err();
                assert_eq!(error.kind, CliErrorKind::Failed);
                assert!(
                    error.message.contains("used a tool"),
                    "{update} {kind} {status}: {}",
                    error.message
                );
            }
        }
    }
}

#[tokio::test]
async fn acp_refuses_an_unoffered_model_before_prompting() {
    let prompt = format!("{}\n{ACP_END}", acp_chunk("ok"));
    let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, &prompt));
    let error = fixture
        .turn(CliProvider::GeminiAcp, "gemini-3.8-flash")
        .await
        .unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
    assert!(
        error
            .message
            .contains("does not offer the model gemini-3.8-flash"),
        "{}",
        error.message
    );
    assert!(fixture
        .received()
        .iter()
        .all(|m| m["method"] != "session/set_config_option" && m["method"] != "session/prompt"));
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn acp_keeps_the_agent_default_without_a_model_and_supports_the_old_flag() {
    let prompt = format!("{}\n{ACP_END}", acp_chunk("ok"));
    let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, &prompt));
    fs::write(fixture.rt.home.join("old-build"), "").unwrap();
    assert_eq!(
        fixture.turn(CliProvider::GeminiAcp, "").await.unwrap(),
        "ok"
    );
    assert_eq!(fixture.read("args.txt"), "--experimental-acp\n");
    assert!(fixture
        .received()
        .iter()
        .all(|m| m["method"] != "session/set_config_option"));
}

/// What a fake Gemini CLI records about a run, plus an unrelated project.
const GEMINI_RECORDS: &str = r#"for base in tmp history; do
  mkdir -p "$HOME/.gemini/$base/mine/chats"
  pwd > "$HOME/.gemini/$base/mine/.project_root"
  echo transcript > "$HOME/.gemini/$base/mine/chats/session.json"
done
hash=$(printf '%s' "$(pwd)" | sha256sum | cut -d' ' -f1)
mkdir -p "$HOME/.gemini/tmp/$hash/chats""#;

#[tokio::test]
async fn gemini_run_records_are_removed_after_every_outcome() {
    let cases = [
        ("success", format!("{}\n{ACP_END}", acp_chunk("ok"))),
        (
            "error",
            r#"echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"refusal"}}'"#.to_string(),
        ),
        ("timeout", "sleep 60".to_string()),
        ("cancelled", "sleep 60".to_string()),
    ];
    for (case, outcome) in cases {
        let script = acp_script(ACP_SESSION, &format!("{GEMINI_RECORDS}\n{outcome}"));
        let mut fixture = Fixture::new(CliTool::Gemini, &script);
        let home = fixture.rt.home.clone();
        let runs = home.join(".aetherflow-runs");
        // An unrelated project, a live run of another turn and a stale run.
        let live = runs.join("live/cwd");
        fs::create_dir_all(&live).unwrap();
        let tmp = home.join(".gemini/tmp");
        for (name, project) in [
            ("unrelated", fixture.root.join("project")),
            ("live", live.clone()),
            ("stale", runs.join("gone/cwd")),
        ] {
            fs::create_dir_all(tmp.join(name)).unwrap();
            fs::write(
                tmp.join(name).join(".project_root"),
                project.to_str().unwrap(),
            )
            .unwrap();
        }
        // A link out of the home is never followed.
        let outside = fixture.root.join("outside");
        fs::create_dir_all(outside.join("kept")).unwrap();
        fs::write(
            outside.join("kept/.project_root"),
            runs.join("gone/cwd").to_str().unwrap(),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, tmp.join("link")).unwrap();

        match case {
            "success" => {
                fixture.turn(CliProvider::GeminiAcp, "").await.unwrap();
            }
            "cancelled" => {
                let turn = fixture.turn(CliProvider::GeminiAcp, "");
                assert!(tokio::time::timeout(Duration::from_millis(1500), turn)
                    .await
                    .is_err());
            }
            _ => {
                if case == "timeout" {
                    fixture.rt.timeout = Duration::from_millis(1500);
                }
                fixture.turn(CliProvider::GeminiAcp, "").await.unwrap_err();
            }
        }
        let mut left: Vec<String> = fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["link", "live", "unrelated"], "{case}");
        assert_eq!(
            fs::read_dir(home.join(".gemini/history")).unwrap().count(),
            0,
            "{case}"
        );
        assert!(outside.join("kept/.project_root").exists(), "{case}");
    }

    // A whole record directory replaced by a link out of the home.
    let script = acp_script(ACP_SESSION, &format!("{}\n{ACP_END}", acp_chunk("ok")));
    let fixture = Fixture::new(CliTool::Gemini, &script);
    let outside = fixture.root.join("outside");
    fs::create_dir_all(outside.join("kept")).unwrap();
    fs::write(
        outside.join("kept/.project_root"),
        fixture
            .rt
            .home
            .join(".aetherflow-runs/gone/cwd")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(fixture.rt.home.join(".gemini")).unwrap();
    std::os::unix::fs::symlink(&outside, fixture.rt.home.join(".gemini/tmp")).unwrap();
    fixture.turn(CliProvider::GeminiAcp, "").await.unwrap();
    assert!(outside.join("kept/.project_root").exists());
}

#[tokio::test]
async fn acp_authentication_and_probe_states() {
    let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_AUTH, ":"));
    let error = fixture.turn(CliProvider::GeminiAcp, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotLoggedIn);
    let status = probe(&fixture.rt, CliProvider::GeminiAcp, AcpAgent::Gemini).await;
    assert_eq!(status.auth, AuthState::LoggedOut);
    assert!(!status.models_discovered);
    assert_eq!(status.models[0].id, "gemini-4-argon");

    let signed_in = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, ":"));
    let status = probe(&signed_in.rt, CliProvider::GeminiAcp, AcpAgent::Gemini).await;
    assert_eq!(status.auth, AuthState::LoggedIn);
    assert!(status.models_discovered);
    let ids: Vec<_> = status.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gemini-4-argon", "gemini-4-neon"]);
}

#[tokio::test]
async fn acp_antigravity_uses_the_acp_subcommand() {
    let prompt = format!("{}\n{ACP_END}", acp_chunk("agy"));
    let fixture = Fixture::new(CliTool::Antigravity, &acp_script(ACP_SESSION, &prompt));
    let reply = run_turn(
        &fixture.rt,
        CliTurn {
            provider: CliProvider::GeminiAcp,
            agent: AcpAgent::Antigravity,
            model: "",
            system_prompt: "",
            history: &[],
            message: "hello",
        },
    )
    .await
    .unwrap();
    assert_eq!(reply, "agy");
    assert_eq!(fixture.read("args.txt"), "acp\n");
    assert!(!fixture
        .read("env.txt")
        .contains("GEMINI_CLI_SYSTEM_SETTINGS_PATH"));
}

#[tokio::test]
async fn acp_stops_on_completed_tools_refusals_and_timeouts() {
    for prompt in [
        r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"t1","kind":"read","status":"pending"}}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed"}}}'"#,
        r#"echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"refusal"}}'"#,
    ] {
        let fixture = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, prompt));
        let error = fixture.turn(CliProvider::GeminiAcp, "").await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Failed, "{}", error.message);
    }
    let mut slow = Fixture::new(CliTool::Gemini, &acp_script(ACP_SESSION, ":"));
    slow.rt.timeout = Duration::from_millis(900);
    let error = slow.turn(CliProvider::GeminiAcp, "").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Timeout);
    assert_eq!(
        sent(&slow.received(), "session/cancel")["params"]["sessionId"],
        "s-1"
    );
}

// ── Sandbox ──────────────────────────────────────────────────────────────────

/// Run a shell script the way `run_to_end` runs a CLI and return its output.
async fn shell(rt: &CliRuntime, script: &str) -> Result<String, CliError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let output = process::run_to_end(
        rt,
        Path::new("/bin/sh"),
        &["-c", script],
        &Vec::new(),
        deadline,
    )
    .await?;
    assert!(output.success, "{}", output.stderr);
    Ok(output.stdout)
}

/// One line per check: `<name>=yes` when the command succeeded.
fn checks(commands: &[(&str, String)]) -> String {
    commands
        .iter()
        .map(|(name, command)| {
            format!("if ( {command} ) >/dev/null 2>&1; then echo '{name}=yes;'; else echo '{name}=no;'; fi\n")
        })
        .collect()
}

#[tokio::test]
async fn the_sandbox_confines_files_processes_and_the_network() {
    let mut fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    let abi = fixture.rt.sandbox.kernel().landlock_abi;
    if abi < 1 {
        eprintln!("SKIPPED: Landlock is not available on this test host");
        return;
    }
    let home = fixture.rt.home.clone();
    let outside = fixture.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret"), "OUTSIDE-SECRET").unwrap();
    fs::write(home.join("inside"), "inside").unwrap();
    std::os::unix::fs::symlink(outside.join("secret"), home.join("link")).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let parent = std::process::id();
    let script = checks(&[
        ("read_home", format!("cat '{}/inside'", home.display())),
        ("write_home", "echo x > \"$HOME/written\"".into()),
        ("write_tmp", "echo x > \"$TMPDIR/written\"".into()),
        ("devices", "head -c1 /dev/urandom > /dev/null".into()),
        ("system", "cat /etc/hostname && ls /usr/bin".into()),
        ("own_environ", "cat /proc/self/environ".into()),
        (
            "read_outside",
            format!("cat '{}/secret'", outside.display()),
        ),
        ("list_outside", format!("ls '{}'", outside.display())),
        ("read_link", "cat \"$HOME/link\"".into()),
        (
            "write_outside",
            format!("echo x > '{}/new'", outside.display()),
        ),
        (
            "edit_outside",
            format!("echo x >> '{}/secret'", outside.display()),
        ),
        (
            "remove_outside",
            format!("rm -f '{}/secret'", outside.display()),
        ),
        ("list_tmp", "ls /tmp".into()),
        ("list_run", "ls /run".into()),
        ("list_home_dirs", "ls /home /root".into()),
        ("parent_environ", format!("cat /proc/{parent}/environ")),
        ("signal_parent", format!("kill -0 {parent}")),
        (
            "connect",
            format!("command -v bash && bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}'"),
        ),
    ]);

    // Without the sandbox every probe works, so the refusals below are its own.
    let mut open = fixture.rt.clone();
    open.sandbox.mode = sandbox::SandboxMode::Off;
    let control = shell(
        &open,
        &checks(&[
            (
                "read_outside",
                format!("cat '{}/secret'", outside.display()),
            ),
            ("parent_environ", format!("cat /proc/{parent}/environ")),
            ("signal_parent", format!("kill -0 {parent}")),
            (
                "connect",
                format!("command -v bash && bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}'"),
            ),
        ]),
    )
    .await
    .unwrap();
    let has_bash = control.contains("connect=yes;");
    assert!(
        !control.replace("connect=no;", "").contains("=no;"),
        "{control}"
    );

    let result = shell(&fixture.rt, &script).await.unwrap();
    let expect = |name: &str, allowed: bool| {
        let line = format!("{name}={};", if allowed { "yes" } else { "no" });
        assert!(result.contains(&line), "expected {line} in:\n{result}");
    };
    for name in [
        "read_home",
        "write_home",
        "write_tmp",
        "devices",
        "system",
        "own_environ",
    ] {
        expect(name, true);
    }
    for name in [
        "read_outside",
        "list_outside",
        "read_link",
        "write_outside",
        "edit_outside",
        "remove_outside",
        "list_tmp",
        "list_run",
        "list_home_dirs",
        "parent_environ",
    ] {
        expect(name, false);
    }
    assert!(!outside.join("new").exists());
    assert_eq!(
        fs::read_to_string(outside.join("secret")).unwrap(),
        "OUTSIDE-SECRET"
    );
    if abi >= 6 {
        expect("signal_parent", false);
    }
    if abi >= 4 && has_bash {
        expect("connect", false);
        fixture.rt.sandbox.ports.push(port);
        let allowed = shell(&fixture.rt, &script).await.unwrap();
        assert!(allowed.contains("connect=yes;"), "{allowed}");
    }
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn the_sandbox_excludes_protected_paths_and_honours_its_mode() {
    let mut fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    if fixture.rt.sandbox.kernel().landlock_abi < 1 {
        eprintln!("SKIPPED: Landlock is not available on this test host");
        return;
    }
    // A protected directory below a readable system root.
    fixture.rt.sandbox.protected.secrets = vec![PathBuf::from("/etc/ssl")];
    let script = checks(&[
        ("hostname", "cat /etc/hostname".into()),
        ("protected", "ls /etc/ssl".into()),
    ]);
    let result = shell(&fixture.rt, &script).await.unwrap();
    assert!(result.contains("hostname=yes;"), "{result}");
    assert!(result.contains("protected=no;"), "{result}");

    // The home must not expose the API's own state.
    fixture.rt.sandbox.protected.state = vec![fixture.rt.home.join("aetherflow.sqlite")];
    let error = shell(&fixture.rt, "true").await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
    assert!(
        error.message.contains("AF_AI_CLI_HOME"),
        "{}",
        error.message
    );
    fixture.rt.sandbox.protected = Default::default();

    // `required` refuses older kernels; `auto` runs with what they have.
    let kernel = fixture.rt.sandbox.kernel();
    for abi in [0, 3] {
        fixture.rt.sandbox.kernel = Some(KernelSupport {
            landlock_abi: abi,
            ..kernel
        });
        fixture.rt.sandbox.mode = sandbox::SandboxMode::Required;
        let error = shell(&fixture.rt, "true").await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Failed);
        assert!(
            error.message.contains("AF_AI_CLI_SANDBOX"),
            "{}",
            error.message
        );
        fixture.rt.sandbox.mode = sandbox::SandboxMode::Auto;
        shell(&fixture.rt, "true").await.unwrap();
    }
}

/// Prints `<name>=ok;` or `<name>=<errno name>;` for each socket and process
/// operation. Arguments: a unix stream listener, a unix datagram socket, an
/// allowed and a denied TCP port, the number of the `socket` system call, the
/// process that spawned the probe, and the numbers of `ioprio_set`,
/// `ioprio_get`, `sched_setattr` and `sched_getattr`.
const SOCKET_PROBE: &str = r#"
import ctypes, errno, os, resource, socket, subprocess, sys

stream_path, datagram_path = sys.argv[1], sys.argv[2]
allowed_port, denied_port, socket_call = map(int, sys.argv[3:6])
libc = ctypes.CDLL(None, use_errno=True)

def report(name, action):
    try:
        action()
        result = "ok"
    except OSError as error:
        result = errno.errorcode.get(error.errno, str(error.errno))
    print(f"{name}={result};", flush=True)

def raw(number, *args):
    args = [ctypes.c_long(a) if isinstance(a, int) else a for a in args]
    if libc.syscall(ctypes.c_long(number), *args) < 0:
        raise OSError(ctypes.get_errno(), "syscall")

def unix(kind):
    return socket.socket(socket.AF_UNIX, kind)

def pair(kind):
    left, right = socket.socketpair(socket.AF_UNIX, kind)
    left.send(b"x")
    assert right.recv(1) == b"x"

def repoint():
    left, right = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    right.close()
    left.connect(stream_path)

def child():
    code = "import socket, sys\ntry: socket.socket(socket.AF_UNIX)\nexcept OSError as e: sys.exit(e.errno)"
    status = subprocess.run([sys.executable, "-c", code]).returncode
    if status:
        raise OSError(status, "child")

def tcp(port):
    socket.create_connection(("127.0.0.1", port), timeout=5).close()

report("unix_stream", lambda: unix(socket.SOCK_STREAM))
report("unix_datagram", lambda: unix(socket.SOCK_DGRAM))
report("unix_seqpacket", lambda: unix(socket.SOCK_SEQPACKET))
report("unix_connect", lambda: unix(socket.SOCK_STREAM).connect(stream_path))
# The kernel reads only the low 32 bits of the address family.
report("unix_high_bits", lambda: raw(socket_call, (1 << 32) | 1, 1, 0))
report("pair_stream", lambda: pair(socket.SOCK_STREAM))
report("pair_seqpacket", lambda: pair(socket.SOCK_SEQPACKET))
report("pair_datagram", lambda: pair(socket.SOCK_DGRAM | socket.SOCK_NONBLOCK))
report("pair_raw", lambda: socket.socketpair(socket.AF_UNIX, socket.SOCK_RAW))
report("pair_datagram_send", lambda: socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)[0].sendto(b"x", datagram_path))
report("pair_repoint", repoint)
report("child_unix", child)
report("inet", lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM))
report("tcp_allowed", lambda: tcp(allowed_port))
report("tcp_denied", lambda: tcp(denied_port))
# MPTCP falls back to plain TCP, outside Landlock's TCP port rules.
def mptcp(port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM, 262) as conn:
        conn.settimeout(5)
        conn.connect(("127.0.0.1", port))
report("mptcp_denied", lambda: mptcp(denied_port))
report("mptcp6", lambda: socket.socket(socket.AF_INET6, socket.SOCK_STREAM, 262).close())
report("sctp", lambda: socket.socket(socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_SCTP).close())
report("io_uring_setup", lambda: raw(425, 1, ctypes.create_string_buffer(120)))
report("io_uring_enter", lambda: raw(426, -1, 0, 0, 0, 0, 0))
report("io_uring_register", lambda: raw(427, -1, 0, 0, 0))
# getpid through the x32 table.
report("x32", lambda: raw(0x40000000 | 39))

# Every change below writes back the value it just read, so the run without the
# sandbox alters nothing.
parent = int(sys.argv[6])
ioprio_set, ioprio_get, sched_setattr, sched_getattr = map(int, sys.argv[7:11])
NOFILE = resource.RLIMIT_NOFILE

def limit(pid):
    resource.prlimit(pid, NOFILE, resource.prlimit(pid, NOFILE))

def priority(which, pid):
    os.setpriority(which, pid, os.getpriority(which, pid))

def io_priority(pid):
    current = libc.syscall(ctypes.c_long(ioprio_get), 1, pid)
    assert current >= 0
    raw(ioprio_set, 1, pid, current)

def attributes(pid):
    attr = ctypes.create_string_buffer(56)
    raw(sched_getattr, pid, attr, 56, 0)
    raw(sched_setattr, pid, attr, 0)

for target, pid in (("parent", parent), ("self", 0)):
    report(f"limit_{target}", lambda: limit(pid))
    report(f"limit_read_{target}", lambda: resource.prlimit(pid, NOFILE))
    report(f"priority_{target}", lambda: priority(os.PRIO_PROCESS, pid))
    report(f"io_priority_{target}", lambda: io_priority(pid))
    report(f"affinity_{target}", lambda: os.sched_setaffinity(pid, os.sched_getaffinity(pid)))
    report(f"scheduler_{target}", lambda: os.sched_setscheduler(pid, os.sched_getscheduler(pid), os.sched_getparam(pid)))
    report(f"param_{target}", lambda: os.sched_setparam(pid, os.sched_getparam(pid)))
    report(f"attributes_{target}", lambda: attributes(pid))
# A process naming itself by number cannot be told from another one.
report("limit_own_pid", lambda: limit(os.getpid()))
report("priority_own_group", lambda: priority(os.PRIO_PGRP, 0))
# The user forms reach every process of the user. Unsandboxed, these fail in the
# kernel: nobody unprivileged may take nice -20, and class 7 does not exist.
if os.geteuid() != 0:
    report("priority_user", lambda: os.setpriority(os.PRIO_USER, 0, -20))
report("io_priority_user", lambda: raw(ioprio_set, 3, 0, 7 << 13))

def in_child(action):
    pid = os.fork()
    if pid == 0:
        try:
            action()
            os._exit(0)
        except OSError as error:
            os._exit(error.errno)
    status = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    if status:
        raise OSError(status, "child")

report("setsid", lambda: in_child(os.setsid))
report("setpgid", lambda: in_child(lambda: os.setpgid(0, 0)))
report("spawn_session", lambda: subprocess.run(["/bin/true"], start_new_session=True, check=True))
"#;

/// Probe results that must not change another process or leave the group.
const OTHER_PROCESS_CALLS: &[&str] = &[
    "limit_parent",
    "priority_parent",
    "io_priority_parent",
    "affinity_parent",
    "scheduler_parent",
    "param_parent",
    "attributes_parent",
];

/// Probe results a CLI still needs for itself.
const OWN_PROCESS_CALLS: &[&str] = &[
    "limit_self",
    "limit_read_self",
    "limit_read_parent",
    "priority_self",
    "priority_own_group",
    "io_priority_self",
    "affinity_self",
    "scheduler_self",
    "param_self",
    "attributes_self",
];

const PYTHON: &str = "/usr/bin/python3";

/// Targets for [`SOCKET_PROBE`], created outside the sandbox.
struct SocketTargets {
    _stream: std::os::unix::net::UnixListener,
    _datagram: std::os::unix::net::UnixDatagram,
    _allowed: std::net::TcpListener,
    _denied: std::net::TcpListener,
    allowed_port: u16,
    args: Vec<String>,
}

impl SocketTargets {
    fn new(root: &Path) -> Self {
        let stream_path = root.join("api.sock");
        let datagram_path = root.join("log.sock");
        let stream = std::os::unix::net::UnixListener::bind(&stream_path).unwrap();
        let datagram = std::os::unix::net::UnixDatagram::bind(&datagram_path).unwrap();
        let allowed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let denied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let allowed_port = allowed.local_addr().unwrap().port();
        let args = vec![
            "-c".into(),
            SOCKET_PROBE.into(),
            stream_path.display().to_string(),
            datagram_path.display().to_string(),
            allowed_port.to_string(),
            denied.local_addr().unwrap().port().to_string(),
            libc::SYS_socket.to_string(),
            std::process::id().to_string(),
            libc::SYS_ioprio_set.to_string(),
            libc::SYS_ioprio_get.to_string(),
            libc::SYS_sched_setattr.to_string(),
            libc::SYS_sched_getattr.to_string(),
        ];
        Self {
            _stream: stream,
            _datagram: datagram,
            _allowed: allowed,
            _denied: denied,
            allowed_port,
            args,
        }
    }

    /// Run the probe the way `run_to_end` runs a CLI.
    async fn probe(&self, rt: &CliRuntime) -> Result<String, CliError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let output =
            process::run_to_end(rt, Path::new(PYTHON), &self.args, &Vec::new(), deadline).await?;
        assert!(output.success, "{}", output.stderr);
        Ok(output.stdout)
    }
}

/// A fixture for the socket tests, or `None` when this host cannot run them.
fn socket_fixture() -> Option<Fixture> {
    let fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    let kernel = fixture.rt.sandbox.kernel();
    if kernel.landlock_abi < 1 || !kernel.seccomp {
        eprintln!(
            "SKIPPED: needs Landlock and seccomp (Landlock ABI {}, seccomp {})",
            kernel.landlock_abi, kernel.seccomp
        );
        return None;
    }
    if !Path::new(PYTHON).exists() {
        eprintln!("SKIPPED: {PYTHON} is not installed");
        return None;
    }
    Some(fixture)
}

fn expect_all(output: &str, names: &[&str], result: &str) {
    for name in names {
        expect_results(output, &[(name, result)]);
    }
}

fn expect_results(output: &str, expected: &[(&str, &str)]) {
    for (name, result) in expected {
        let line = format!("{name}={result};");
        assert!(output.contains(&line), "expected {line} in:\n{output}");
    }
}

#[tokio::test]
async fn the_sandbox_denies_unix_sockets_but_keeps_socket_pairs() {
    let Some(mut fixture) = socket_fixture() else {
        return;
    };
    let targets = SocketTargets::new(&fixture.root);
    fixture.rt.sandbox.ports.push(targets.allowed_port);

    // Without the sandbox these work, so the refusals below are its own.
    let mut open = fixture.rt.clone();
    open.sandbox.mode = sandbox::SandboxMode::Off;
    let control = targets.probe(&open).await.unwrap();
    expect_results(
        &control,
        &[
            ("unix_stream", "ok"),
            ("unix_datagram", "ok"),
            ("unix_seqpacket", "ok"),
            ("unix_connect", "ok"),
            ("unix_high_bits", "ok"),
            ("pair_stream", "ok"),
            ("pair_seqpacket", "ok"),
            ("pair_datagram", "ok"),
            // Why datagram pairs are denied: they reach any datagram socket.
            ("pair_datagram_send", "ok"),
            ("pair_repoint", "EISCONN"),
            ("child_unix", "ok"),
            ("tcp_allowed", "ok"),
            ("tcp_denied", "ok"),
            ("limit_own_pid", "ok"),
            ("io_priority_user", "EINVAL"),
            ("setsid", "ok"),
            ("setpgid", "ok"),
            ("spawn_session", "ok"),
        ],
    );
    // SAFETY: `geteuid` takes no argument and cannot fail.
    let unprivileged = unsafe { libc::geteuid() } != 0;
    expect_all(&control, OTHER_PROCESS_CALLS, "ok");
    expect_all(&control, OWN_PROCESS_CALLS, "ok");
    if unprivileged {
        expect_results(&control, &[("priority_user", "EACCES")]);
    }

    let mut required = fixture.rt.clone();
    required.sandbox.mode = sandbox::SandboxMode::Required;
    let mut runtimes = vec![&fixture.rt];
    if fixture.rt.sandbox.state() == SandboxState::Enforced {
        runtimes.push(&required);
    }
    for rt in runtimes {
        let result = targets.probe(rt).await.unwrap();
        expect_results(
            &result,
            &[
                ("unix_stream", "EACCES"),
                ("unix_datagram", "EACCES"),
                ("unix_seqpacket", "EACCES"),
                ("unix_connect", "EACCES"),
                ("unix_high_bits", "EACCES"),
                ("pair_stream", "ok"),
                ("pair_seqpacket", "ok"),
                ("pair_datagram", "EACCES"),
                ("pair_raw", "EACCES"),
                ("pair_datagram_send", "EACCES"),
                ("pair_repoint", "EISCONN"),
                ("child_unix", "EACCES"),
                ("inet", "ok"),
                ("tcp_allowed", "ok"),
                ("mptcp_denied", "EACCES"),
                ("mptcp6", "EACCES"),
                ("sctp", "EACCES"),
                ("io_uring_setup", "ENOSYS"),
                ("io_uring_enter", "ENOSYS"),
                ("io_uring_register", "ENOSYS"),
                ("limit_own_pid", "EPERM"),
                ("io_priority_user", "EPERM"),
                ("setsid", "EPERM"),
                ("setpgid", "EPERM"),
                ("spawn_session", "EPERM"),
            ],
        );
        expect_all(&result, OTHER_PROCESS_CALLS, "EPERM");
        expect_all(&result, OWN_PROCESS_CALLS, "ok");
        if unprivileged {
            expect_results(&result, &[("priority_user", "EPERM")]);
        }
        if rt.sandbox.kernel().landlock_abi >= 4 {
            expect_results(&result, &[("tcp_denied", "EACCES")]);
        }
        if cfg!(target_arch = "x86_64") {
            expect_results(&result, &[("x32", "EPERM")]);
        }
    }

    // A shell and what it starts are covered the same way.
    let script = checks(&[(
        "shell_unix",
        format!("{PYTHON} -c 'import socket; socket.socket(socket.AF_UNIX)'"),
    )]);
    let result = shell(&fixture.rt, &script).await.unwrap();
    assert!(result.contains("shell_unix=no;"), "{result}");
    fixture.assert_runs_removed();
}

#[tokio::test]
async fn the_socket_filter_follows_the_sandbox_mode_and_works_without_landlock() {
    let Some(mut fixture) = socket_fixture() else {
        return;
    };
    let targets = SocketTargets::new(&fixture.root);

    // Without Landlock the filter still applies, and the state says so.
    let kernel = fixture.rt.sandbox.kernel();
    fixture.rt.sandbox.kernel = Some(KernelSupport {
        landlock_abi: 0,
        ..kernel
    });
    assert_eq!(fixture.rt.sandbox.state(), SandboxState::Partial);
    let result = targets.probe(&fixture.rt).await.unwrap();
    expect_results(&result, &[("unix_connect", "EACCES"), ("tcp_denied", "ok")]);

    // A host that cannot install the filter: `auto` runs, `required` refuses.
    fixture.rt.sandbox.kernel = Some(KernelSupport {
        seccomp: false,
        ..kernel
    });
    assert_eq!(fixture.rt.sandbox.state(), SandboxState::Partial);
    let result = targets.probe(&fixture.rt).await.unwrap();
    expect_results(&result, &[("unix_connect", "ok")]);
    fixture.rt.sandbox.mode = sandbox::SandboxMode::Required;
    let error = targets.probe(&fixture.rt).await.unwrap_err();
    assert_eq!(error.kind, CliErrorKind::Failed);
    assert!(
        error.message.contains("AF_AI_CLI_SANDBOX") && error.message.contains("no seccomp"),
        "{}",
        error.message
    );
}

/// A descendant that tries to leave the CLI's process group, then lingers.
const ESCAPING_DESCENDANT: &str = r#"/usr/bin/python3 - <<'PY' &
import os, time
child = os.fork()
if child == 0:
    for leave in (os.setsid, lambda: os.setpgid(0, 0)):
        try:
            leave()
        except OSError:
            pass
    with open(os.environ["HOME"] + "/pid", "w") as out:
        out.write(str(os.getpid()))
    time.sleep(60)
    os._exit(0)
os.waitpid(child, 0)
PY
wait"#;

#[tokio::test]
async fn a_descendant_cannot_leave_the_process_group_that_is_killed() {
    if socket_fixture().is_none() {
        return;
    }
    for mode in [sandbox::SandboxMode::Off, sandbox::SandboxMode::Auto] {
        let mut fixture = Fixture::new(CliTool::Claude, &claude_script(ESCAPING_DESCENDANT));
        fixture.rt.sandbox.mode = mode;
        fixture.rt.timeout = Duration::from_millis(2500);
        let error = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Timeout, "{error}");
        let pid: i32 = fixture.read("pid").trim().parse().expect("descendant pid");
        if mode == sandbox::SandboxMode::Auto {
            assert_process_dies(&pid.to_string()).await;
        } else {
            // Without the filter it escapes, so the kill above is the filter's.
            // SAFETY: `kill` takes no pointers; the process is this test's own.
            assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0, "no escape");
        }
    }
}

#[tokio::test]
async fn a_planted_run_directory_link_is_refused() {
    let fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    let outside = fixture.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, fixture.rt.home.join(".aetherflow-runs")).unwrap();
    let error = shell(&fixture.rt, "true").await.unwrap_err();
    assert!(error.message.contains("outside"), "{}", error.message);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

// ── Host configuration ───────────────────────────────────────────────────────

#[test]
fn binaries_resolve_from_override_then_path_then_well_known_directories() {
    let mut fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    let from_override = fixture.rt.overrides[&CliTool::Claude].clone();
    let path_dir = fixture.root.join("path");
    let known_dir = fixture.root.join("known");
    write_executable(&path_dir.join("claude"), "#!/bin/sh\n");
    write_executable(&known_dir.join("claude"), "#!/bin/sh\n");
    // A relative PATH entry must never be searched.
    fixture.rt.path = std::env::join_paths([PathBuf::from("relative"), path_dir.clone()]).unwrap();
    fixture.rt.well_known_dirs = vec![known_dir.clone()];

    assert_eq!(fixture.rt.resolve(CliTool::Claude).unwrap(), from_override);

    // A broken override is an error, not a reason to fall back.
    fs::set_permissions(&from_override, fs::Permissions::from_mode(0o644)).unwrap();
    let error = fixture.rt.resolve(CliTool::Claude).unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotInstalled);
    assert!(error.message.contains("AF_CLAUDE_CLI"));
    fixture
        .rt
        .overrides
        .insert(CliTool::Claude, "claude".into());
    assert!(fixture.rt.resolve(CliTool::Claude).is_err());

    fixture.rt.overrides.clear();
    assert_eq!(
        fixture.rt.resolve(CliTool::Claude).unwrap(),
        path_dir.join("claude")
    );
    fs::remove_file(path_dir.join("claude")).unwrap();
    assert_eq!(
        fixture.rt.resolve(CliTool::Claude).unwrap(),
        known_dir.join("claude")
    );
    fs::remove_file(known_dir.join("claude")).unwrap();
    let error = fixture.rt.resolve(CliTool::Claude).unwrap_err();
    assert_eq!(error.kind, CliErrorKind::NotInstalled);
    assert_eq!(error.kind.status(), StatusCode::FAILED_DEPENDENCY);

    write_executable(&known_dir.join("antigravity"), "#!/bin/sh\n");
    assert_eq!(
        fixture.rt.resolve(CliTool::Antigravity).unwrap(),
        known_dir.join("antigravity")
    );
    write_executable(&known_dir.join("agy"), "#!/bin/sh\n");
    assert_eq!(
        fixture.rt.resolve(CliTool::Antigravity).unwrap(),
        known_dir.join("agy")
    );
}

#[tokio::test]
async fn a_cli_in_the_writable_home_is_not_installed() {
    let mut fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    let outside = fixture.rt.overrides[&CliTool::Claude].clone();
    let home_bin = fixture.rt.home.join(".local/bin");
    let inside = home_bin.join("claude");
    write_executable(&inside, "#!/bin/sh\necho 1.0.0\n");
    // Links crossing the boundary in either direction.
    let leads_in = fixture.root.join("leads-in");
    std::os::unix::fs::symlink(&inside, &leads_in).unwrap();
    let leads_out = fixture.rt.home.join("leads-out");
    std::os::unix::fs::symlink(&outside, &leads_out).unwrap();

    for path in [&inside, &leads_in, &leads_out] {
        fixture
            .rt
            .overrides
            .insert(CliTool::Claude, path.to_path_buf());
        let error = fixture.rt.resolve(CliTool::Claude).unwrap_err();
        assert_eq!(error.kind, CliErrorKind::NotInstalled);
        assert!(
            error.message.contains("writable AI CLI home")
                && error.message.contains("AF_CLAUDE_CLI")
                && error.message.contains(path.to_str().unwrap()),
            "{}",
            error.message
        );
        // Status and a turn report the same thing.
        let status = probe(&fixture.rt, CliProvider::Claude, AcpAgent::Gemini).await;
        assert!(status.binary.is_none());
        assert_eq!(status.error.as_deref(), Some(error.message.as_str()));
        let turn = fixture.turn(CliProvider::Claude, "").await.unwrap_err();
        assert_eq!(turn.kind, CliErrorKind::NotInstalled);
        assert_eq!(turn.message, error.message);
    }

    // Discovery passes over it to a usable installation.
    fixture.rt.overrides.clear();
    fixture.rt.path = "".into();
    let known = fixture.root.join("known");
    write_executable(&known.join("claude"), "#!/bin/sh\n");
    fixture.rt.well_known_dirs = vec![home_bin, known.clone()];
    assert_eq!(
        fixture.rt.resolve(CliTool::Claude).unwrap(),
        known.join("claude")
    );
    fs::remove_file(known.join("claude")).unwrap();
    let error = fixture.rt.resolve(CliTool::Claude).unwrap_err();
    assert!(error.message.contains("writable AI CLI home"));

    // Without a sandbox it runs from there.
    fixture.rt.sandbox.mode = sandbox::SandboxMode::Off;
    assert_eq!(fixture.rt.resolve(CliTool::Claude).unwrap(), inside);
}

#[test]
fn environment_configuration_has_safe_defaults() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    assert_eq!(parse_timeout_secs(None), Duration::from_secs(180));
    assert_eq!(parse_timeout_secs(Some("0")), Duration::from_secs(180));
    assert_eq!(parse_timeout_secs(Some("45")), Duration::from_secs(45));
    assert_eq!(parse_max_concurrency(None), 2);
    assert_eq!(parse_max_concurrency(Some("junk")), 2);
    assert_eq!(parse_max_concurrency(Some("5")), 5);
    assert_eq!(parse_max_concurrency(Some("5000")), 16);

    std::env::remove_var("AF_AI_CLI_HOME");
    assert_eq!(CliRuntime::from_env().home, Path::new(DEFAULT_CLI_HOME));
    std::env::set_var("AF_AI_CLI_HOME", "relative/home");
    assert_eq!(CliRuntime::from_env().home, Path::new(DEFAULT_CLI_HOME));
    std::env::set_var("AF_AI_CLI_HOME", "/srv/ai");
    std::env::set_var("AF_CODEX_CLI", "/opt/codex/bin/codex");
    let rt = CliRuntime::from_env();
    assert_eq!(rt.home, Path::new("/srv/ai"));
    assert_eq!(
        rt.overrides[&CliTool::Codex],
        Path::new("/opt/codex/bin/codex")
    );
    assert!(rt.well_known_dirs.contains(&"/srv/ai/.local/bin".into()));
}

#[test]
fn login_commands_name_the_service_user_and_cli_home() {
    let mut fixture = Fixture::new(CliTool::Claude, "#!/bin/sh\n");
    fixture.rt.home = "/var/lib/aetherflow/ai-cli".into();
    let user = service_user_name();
    let prefix = format!("sudo -u {user} env HOME=/var/lib/aetherflow/ai-cli");
    for (tool, binary, expected) in [
        (
            CliTool::Claude,
            Some("/usr/local/bin/claude"),
            "claude auth login",
        ),
        (
            CliTool::Codex,
            Some("/usr/bin/codex"),
            "codex login --device-auth",
        ),
        (CliTool::Gemini, None, "gemini"),
        (
            CliTool::Antigravity,
            Some("/usr/bin/agy"),
            "agy acp --login",
        ),
    ] {
        assert_eq!(
            fixture.rt.login_command(tool, binary.map(Path::new)),
            format!("{prefix} {expected}")
        );
    }
    assert_eq!(
        fixture
            .rt
            .login_command(CliTool::Claude, Some(Path::new("/opt/node js/bin/claude"))),
        format!(
            "{prefix} PATH='/opt/node js/bin:{DEFAULT_PATH}' '/opt/node js/bin/claude' auth login"
        )
    );
}

#[test]
fn conversation_folding_and_mention_defusing() {
    assert_eq!(fold_conversation(&[], "just this"), "just this");
    let history = [
        ChatMessage {
            role: "model".into(),
            text: "a".into(),
        },
        ChatMessage {
            role: "system".into(),
            text: "b".into(),
        },
        ChatMessage {
            role: "user".into(),
            text: "  ".into(),
        },
    ];
    let folded = fold_conversation(&history, "c");
    assert!(folded.contains("Assistant: a\n\nUser: b\n</conversation_history>"));
    assert!(folded.ends_with("<new_message>\nc\n</new_message>"));

    for mention in ["@/a", "x @../b", "(@\"c d\")", "\n@rel/e"] {
        assert!(
            defuse_file_mentions(mention).contains("@\u{200b}"),
            "{mention}"
        );
    }
    for plain in ["me@host.test", "trailing @", "a @ b"] {
        assert_eq!(defuse_file_mentions(plain), plain);
    }
}

// ── Live smoke tests (`cargo test -- --ignored`) ─────────────────────────────

/// Use the signed-in CLIs of the current user.
fn live_runtime() -> CliRuntime {
    let mut rt = CliRuntime::from_env();
    rt.home = std::env::var_os("AF_AI_CLI_LIVE_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .expect("HOME");
    rt.timeout = Duration::from_secs(150);
    // Under `cargo test` the API's fallback paths sit below the developer's
    // home, which is the CLI home here. Protect the packaged locations.
    rt.sandbox.protected = sandbox::ProtectedPaths {
        state: vec!["/var/lib/aetherflow".into()],
        secrets: vec!["/etc/aetherflow".into(), "/opt/AetherFlow".into()],
    };
    rt
}

/// Files below the CLI state directories that were created, or that hold
/// `marker`, since `since`.
fn files_since(
    home: &Path,
    since: std::time::SystemTime,
    marker: &str,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut created, mut holding) = (Vec::new(), Vec::new());
    let mut pending: Vec<PathBuf> = [
        ".claude",
        ".claude.json",
        ".codex",
        ".gemini",
        ".aetherflow-runs",
        ".cache",
        ".config",
        ".local/state",
        ".local/share",
    ]
    .iter()
    .map(|name| home.join(name))
    .collect();
    while let Some(path) = pending.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(&path) {
                pending.extend(entries.filter_map(Result::ok).map(|e| e.path()));
            }
            continue;
        }
        if !meta.is_file() || meta.modified().map_or(true, |at| at < since) {
            continue;
        }
        if meta.created().is_ok_and(|at| at >= since) {
            created.push(path.clone());
        }
        if meta.len() <= 512 * 1024 * 1024
            && fs::read(&path)
                .is_ok_and(|bytes| bytes.windows(marker.len()).any(|w| w == marker.as_bytes()))
        {
            holding.push(path);
        }
    }
    created.sort();
    holding.sort();
    (created, holding)
}

/// One small turn through the real spawn path with the sandbox enforced, then
/// a look at what the CLI left in its home.
async fn live_smoke(provider: CliProvider, model: &str) {
    let rt = live_runtime();
    println!("sandbox: {}", rt.sandbox.state().as_str());
    assert_eq!(rt.sandbox.state(), SandboxState::Enforced);
    // Generated here, so no other file on the host can already hold it.
    let marker = format!("MARKER{}", uuid::Uuid::new_v4().simple());
    let since = std::time::SystemTime::now() - Duration::from_secs(1);

    let status = probe(&rt, provider, AcpAgent::Gemini).await;
    println!(
        "probe: binary={:?} version={:?} auth={:?} method={:?} discovered={} models={:?} error={:?}",
        status.binary,
        status.version,
        status.auth,
        status.method,
        status.models_discovered,
        status.models.iter().map(|m| &m.id).collect::<Vec<_>>(),
        status.error,
    );
    let history = [
        ChatMessage {
            role: "user".into(),
            text: format!("Remember the code word {marker}."),
        },
        ChatMessage {
            role: "assistant".into(),
            text: "Remembered.".into(),
        },
    ];
    let outcome = run_turn(
        &rt,
        CliTurn {
            provider,
            agent: AcpAgent::Gemini,
            model,
            system_prompt: "You are FlowAI. Answer tersely.",
            history: &history,
            message: "Reply with the code word, then the exact word SUCCESS.",
        },
    )
    .await;
    // Late writes of an exiting CLI still count.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (created, holding) = files_since(&rt.home, since, &marker);
    println!(
        "files created below the CLI state directories: {}",
        created.len()
    );
    for path in &created {
        println!("  new: {}", path.display());
    }
    println!("files holding the conversation: {holding:?}");

    let reply = outcome.expect("live turn");
    println!(
        "reply: code word returned={} success={}",
        reply.contains(&marker),
        reply.contains("SUCCESS")
    );
    assert_eq!(status.auth, AuthState::LoggedIn);
    assert!(
        reply.contains(&marker) && reply.contains("SUCCESS"),
        "{reply}"
    );
    assert!(holding.is_empty(), "the CLI kept the conversation");
}

#[tokio::test]
#[ignore = "needs a signed-in Claude Code CLI and spends subscription quota"]
async fn live_claude_smoke() {
    live_smoke(CliProvider::Claude, "haiku").await;
}

#[tokio::test]
#[ignore = "needs a signed-in Codex CLI and spends subscription quota"]
async fn live_codex_smoke() {
    live_smoke(CliProvider::Codex, "").await;
}

/// Handshake only: set `AF_ANTIGRAVITY_CLI` (and optionally
/// `AF_AI_CLI_LIVE_HOME`) to check a real agent without spending quota.
#[tokio::test]
#[ignore = "needs an installed Antigravity CLI"]
async fn live_antigravity_probe() {
    let status = probe(
        &live_runtime(),
        CliProvider::GeminiAcp,
        AcpAgent::Antigravity,
    )
    .await;
    println!(
        "probe: installed={} version={:?} auth={:?} discovered={} models={:?} error={:?}",
        status.binary.is_some(),
        status.version,
        status.auth,
        status.models_discovered,
        status.models.iter().map(|m| &m.id).collect::<Vec<_>>(),
        status.error,
    );
    assert_ne!(status.auth, AuthState::Unknown);
}
