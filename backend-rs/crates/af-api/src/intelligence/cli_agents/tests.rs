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
async fn invalid_models_never_reach_the_command_line() {
    let fixture = Fixture::new(CliTool::Claude, &claude_script("exit 1"));
    for model in ["--dangerously-skip-permissions", "opus;rm", "a b"] {
        let error = fixture.turn(CliProvider::Claude, model).await.unwrap_err();
        assert_eq!(error.kind, CliErrorKind::Failed);
    }
    assert_eq!(fixture.read("args.txt"), "");
}

// ── Codex ────────────────────────────────────────────────────────────────────

const SIGNED_IN: &str = r#"echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"person@example.com","planType":"plus"},"requiresOpenaiAuth":true}}'"#;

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

// ── ACP ──────────────────────────────────────────────────────────────────────

const ACP_SESSION: &str = r#"echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1","configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-argon","options":[{"value":"gemini-4-argon","name":"Gemini 4 Argon"},{"group":"more","name":"More","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"}]}]}]}}'"#;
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
