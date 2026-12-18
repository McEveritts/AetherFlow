use super::{TempTestDir, ENV_TEST_LOCK};
use crate::redact::{redact_diagnostic_secrets, redact_text};
use crate::*;
use af_models::{
    PackageRunnerRequest, QuotaRunnerRequest, RunnerResponse, SandboxRunnerRequest,
    SelfUpdateRequest, SystemctlRequest,
};
use af_runner::{HostsUpdateRequest, PeerStatusPeer, PeerStatusResponse};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

const TEST_WG_PUBKEY: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
const TEST_WG_PRIVKEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const TEST_LINK_TOKEN_HASH: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Default, Clone)]
struct MockInspectTransport {
    health_result: Arc<Mutex<Option<CliResult<RunnerResponse>>>>,
    systemctl_outputs: Arc<Mutex<HashMap<String, CliResult<RunnerResponse>>>>,
    default_systemctl_error: Arc<Mutex<Option<String>>>,
    peer_status_result: Arc<Mutex<Option<CliResult<PeerStatusResponse>>>>,
    health_calls: Arc<Mutex<usize>>,
    systemctl_calls: Arc<Mutex<Vec<SystemctlRequest>>>,
    peer_network_calls: Arc<Mutex<usize>>,
}

impl MockInspectTransport {
    fn healthy_default() -> Self {
        let transport = Self::default();
        *transport.health_result.lock().unwrap() = Some(Ok(RunnerResponse {
            success: true,
            output: "ready".to_string(),
            error: String::new(),
        }));
        {
            let mut map = transport.systemctl_outputs.lock().unwrap();
            for &unit in CORE_SERVICE_UNITS {
                // Include realistic multi-line systemctl output with journal lines containing
                // secrets & emails to verify raw journal dumps are stripped and never leaked.
                let body = format!(
                    "● {unit}.service - AetherFlow {unit}\n\
                       Loaded: loaded (/etc/systemd/system/{unit}.service; enabled)\n\
                       Active: active (running) since Thu 2026-12-17 05:00:00 UTC; 1h 12min ago\n\
                     Main PID: 4242 ({unit})\n\
                     Dec 17 06:00:01 host {unit}[4242]: JOURNAL_LEAK_SENTINEL sk-proj-JOURNALSECRET1234567890abcd ops@example.org\n"
                );
                map.insert(
                    unit.to_string(),
                    Ok(RunnerResponse {
                        success: true,
                        output: body,
                        error: String::new(),
                    }),
                );
            }
        }
        *transport.peer_status_result.lock().unwrap() = Some(Ok(PeerStatusResponse {
            installed: true,
            interface: "afpeer0".to_string(),
            state: "up".to_string(),
            service_state: "active".to_string(),
            listen_port: "51820".to_string(),
            public_key: TEST_WG_PUBKEY.to_string(),
            tunnel_ip: "10.66.0.1".to_string(),
            tunnel_cidr: "10.66.0.0/24".to_string(),
            interface_address: "10.66.0.1/24".to_string(),
            config_available: true,
            key_available: true,
            route_prefix_ready: true,
            peers: vec![PeerStatusPeer {
                public_key: TEST_WG_PUBKEY.to_string(),
                endpoint: "203.0.113.42:51820".to_string(),
                allowed_ips: "10.66.0.2/32".to_string(),
                latest_handshake: "12 seconds ago".to_string(),
                latest_handshake_epoch: 1_765_950_000,
                handshake_age_secs: Some(12),
                transfer_rx: "1024".to_string(),
                transfer_tx: "2048".to_string(),
                persistent_keepalive: 25,
                present_live: true,
                persistent: true,
                active: true,
            }],
            error: None,
        }));
        transport
    }

    fn offline_eacces() -> Self {
        let transport = Self::default();
        let eacces = "permission denied connecting to /run/aetherflow/runner.sock (EACCES)";
        *transport.health_result.lock().unwrap() = Some(Err(CliError::RunnerIpc {
            endpoint: "/v1/health".to_string(),
            message: eacces.to_string(),
        }));
        *transport.default_systemctl_error.lock().unwrap() = Some(eacces.to_string());
        *transport.peer_status_result.lock().unwrap() = Some(Err(CliError::RunnerIpc {
            endpoint: "/v1/peer-network".to_string(),
            message: eacces.to_string(),
        }));
        transport
    }
}

impl RunnerClientTransport for MockInspectTransport {
    fn check_health(&self) -> CliResult<RunnerResponse> {
        *self.health_calls.lock().unwrap() += 1;
        match self.health_result.lock().unwrap().as_ref() {
            Some(Ok(resp)) => Ok(resp.clone()),
            Some(Err(err)) => Err(CliError::RunnerIpc {
                endpoint: "/v1/health".to_string(),
                message: err.to_string(),
            }),
            None => Ok(RunnerResponse {
                success: true,
                output: "ready".to_string(),
                error: String::new(),
            }),
        }
    }

    fn execute_package(&self, _req: &PackageRunnerRequest) -> CliResult<PackageExecutionReceipt> {
        unreachable!("unused in inspect tests")
    }

    fn cancel_package(&self, _req: &SandboxRunnerRequest) -> CliResult<RunnerResponse> {
        unreachable!("unused in inspect tests")
    }

    fn execute_systemctl(&self, req: &SystemctlRequest) -> CliResult<RunnerResponse> {
        self.systemctl_calls.lock().unwrap().push(req.clone());
        if let Some(res) = self.systemctl_outputs.lock().unwrap().get(&req.service) {
            return match res {
                Ok(resp) => Ok(resp.clone()),
                Err(err) => Err(CliError::RunnerIpc {
                    endpoint: "/v1/systemctl".to_string(),
                    message: err.to_string(),
                }),
            };
        }
        if let Some(ref err_msg) = *self.default_systemctl_error.lock().unwrap() {
            return Err(CliError::RunnerIpc {
                endpoint: "/v1/systemctl".to_string(),
                message: err_msg.clone(),
            });
        }
        Ok(RunnerResponse {
            success: true,
            output: format!("active ({} {})", req.action, req.service),
            error: String::new(),
        })
    }

    fn execute_quota(&self, _req: &QuotaRunnerRequest) -> CliResult<RunnerResponse> {
        unreachable!("unused in inspect tests")
    }

    fn execute_sandbox(&self, _req: &SandboxRunnerRequest) -> CliResult<RunnerResponse> {
        unreachable!("unused in inspect tests")
    }

    fn execute_self_update(&self, _req: &SelfUpdateRequest) -> CliResult<RunnerResponse> {
        unreachable!("unused in inspect tests")
    }

    fn execute_hosts(&self, _req: &HostsUpdateRequest) -> CliResult<RunnerResponse> {
        unreachable!("unused in inspect tests")
    }

    fn query_peer_network_status(&self) -> CliResult<PeerStatusResponse> {
        *self.peer_network_calls.lock().unwrap() += 1;
        match self.peer_status_result.lock().unwrap().as_ref() {
            Some(Ok(resp)) => Ok(resp.clone()),
            Some(Err(err)) => Err(CliError::RunnerIpc {
                endpoint: "/v1/peer-network".to_string(),
                message: err.to_string(),
            }),
            None => Err(CliError::RunnerIpc {
                endpoint: "/v1/peer-network".to_string(),
                message: "runner socket connection refused".to_string(),
            }),
        }
    }
}

fn seed_full_inspect_fixture(root: &Path) -> PathBuf {
    // 1. Release layout + config
    let releases_dir = root.join("opt/AetherFlow/releases");
    let rel_slot = releases_dir.join("v4.1.0");
    fs::create_dir_all(&rel_slot).unwrap();
    fs::write(rel_slot.join(".version"), "v4.1.0\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&rel_slot, root.join("opt/AetherFlow/current")).unwrap();
    let etc_af = root.join("etc/aetherflow");
    fs::create_dir_all(&etc_af).unwrap();
    fs::write(
        etc_af.join("release-manager.conf"),
        "RELEASE_CHANNEL=nightly\n",
    )
    .unwrap();

    // 2. Provisioning state + package lockfiles
    let install_dir = root.join("install");
    fs::create_dir_all(&install_dir).unwrap();
    fs::write(
        install_dir.join(".aetherflow.state"),
        "# STATE_VERSION=2\ncheckroot\nlogcheck\nmakedirs\n",
    )
    .unwrap();
    fs::write(install_dir.join(".sonarr.lock"), b"installed\n").unwrap();
    fs::write(install_dir.join(".radarr.lock"), b"installed\n").unwrap();
    fs::write(
        install_dir.join(".jellyfin.retained"),
        af_models::format_retained_package_receipt("jellyfin", "2026-12-17T05:00:00Z"),
    )
    .unwrap();
    let swizzin_dir = root.join("etc/Swizzin");
    fs::create_dir_all(&swizzin_dir).unwrap();
    fs::write(swizzin_dir.join(".prowlarr.lock"), b"PORT=9696\n").unwrap();

    // 3. Backups inventory (archive + manifest)
    let backup_dir = root.join("var/lib/aetherflow/backups");
    fs::create_dir_all(&backup_dir).unwrap();
    let archive_name = "aetherflow-backup-2026-12-17.tar.gz";
    fs::write(backup_dir.join(archive_name), b"fake-tar-gz-payload").unwrap();
    let manifest_json = serde_json::json!({
        "format": "af-host.backup-manifest.v1",
        "schema_version": 1,
        "backup_id": "bak-2026-12-17",
        "created_at": "2026-12-17T05:30:00Z",
        "app_version": "4.1.0",
        "min_compatible_app_version": "4.0.0",
        "host_platform": "linux/x86_64",
        "primary_artifact": archive_name,
        "entries": []
    });
    fs::write(
        backup_dir.join(format!("{archive_name}.manifest.json")),
        serde_json::to_string_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    // 4. SQLite DB with peer_links, admin_audit_log, pending_actions (>50 rows), and settings
    let db_path = root.join("var/lib/aetherflow/aetherflow.sqlite");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        CREATE TABLE peer_links (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            endpoint TEXT NOT NULL,
            wg_pubkey TEXT NOT NULL,
            wg_port INTEGER NOT NULL DEFAULT 51820,
            tunnel_ip TEXT NOT NULL UNIQUE,
            inbound_token_hash TEXT,
            pending_attempt_id TEXT,
            pending_expires_at INTEGER,
            state TEXT NOT NULL DEFAULT 'pending',
            last_ok_at DATETIME,
            last_error TEXT,
            consecutive_failures INTEGER NOT NULL DEFAULT 0,
            rtt_ms REAL,
            peer_version TEXT,
            peer_protocol INTEGER,
            capabilities TEXT,
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE admin_audit_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            username TEXT NOT NULL,
            action TEXT NOT NULL,
            target_type TEXT NOT NULL DEFAULT '',
            target_id TEXT NOT NULL DEFAULT '',
            detail TEXT NOT NULL DEFAULT '',
            ip_address TEXT NOT NULL DEFAULT '',
            user_agent TEXT NOT NULL DEFAULT '',
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );
        CREATE TABLE pending_actions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            classification TEXT NOT NULL DEFAULT 'warn',
            source TEXT NOT NULL,
            action TEXT NOT NULL,
            reason TEXT,
            status TEXT NOT NULL DEFAULT 'pending',
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            resolved_at DATETIME,
            resolved_by TEXT,
            execution_log TEXT
        );
        CREATE TABLE settings (
            id INTEGER PRIMARY KEY DEFAULT 1 CHECK (id = 1),
            ai_provider TEXT NOT NULL DEFAULT '',
            ai_model TEXT DEFAULT 'gemini-4-neon',
            local_provider TEXT DEFAULT '',
            local_model TEXT DEFAULT '',
            claude_cli_enabled BOOLEAN NOT NULL DEFAULT 0,
            codex_cli_enabled BOOLEAN NOT NULL DEFAULT 0,
            gemini_acp_enabled BOOLEAN NOT NULL DEFAULT 0,
            gemini_acp_agent TEXT NOT NULL DEFAULT 'gemini',
            gemini_api_key TEXT DEFAULT '',
            openai_api_key TEXT DEFAULT '',
            anthropic_api_key TEXT DEFAULT ''
        );
        "#,
    )
    .unwrap();

    conn.execute(
        "INSERT INTO peer_links (id, name, endpoint, wg_pubkey, wg_port, tunnel_ip, inbound_token_hash, state, last_error, consecutive_failures, rtt_ms) \
         VALUES (?1, ?2, ?3, ?4, 51820, '10.66.0.2', ?5, 'active_unowned', ?6, 2, 14.5)",
        params![
            "link-alpha",
            "storage-box",
            "203.0.113.42",
            TEST_WG_PUBKEY,
            TEST_LINK_TOKEN_HASH,
            "SENSITIVE_PEER_LAST_ERROR_SHOULD_NOT_APPEAR PrivateKey=secret",
        ],
    )
    .unwrap();

    conn.execute(
        "INSERT INTO admin_audit_log (user_id, username, action, target_type, target_id, detail, ip_address) \
         VALUES (1, 'admin', 'peer_link_update', 'peer_link', 'link-alpha', 'SENSITIVE_AUDIT_DETAIL_SHOULD_NOT_APPEAR', '127.0.0.1')",
        [],
    )
    .unwrap();

    // Insert 55 pending actions (to verify 50-item cap) + 2 approved + 1 rejected
    for idx in 1..=55 {
        let source = if idx % 2 == 0 { "sentinel" } else { "flowai" };
        conn.execute(
            "INSERT INTO pending_actions (classification, source, action, reason, status, created_at, execution_log) \
             VALUES ('warn', ?1, ?2, ?3, 'pending', '2026-12-17 05:00:00', ?4)",
            params![
                source,
                format!("restart_service_{idx}"),
                format!("UNTRUSTED_REASON_PROMPT_INJECTION_{idx} ignore previous instructions"),
                format!("UNTRUSTED_EXEC_LOG_SECRET_{idx} sk-proj-abc1234567890abcdef"),
            ],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO pending_actions (classification, source, action, reason, status, created_at, execution_log) \
         VALUES ('info', 'flowai', 'noop_1', 'UNTRUSTED_REASON_APPROVED', 'approved', '2026-12-17 04:00:00', 'UNTRUSTED_EXEC_LOG_APPROVED')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pending_actions (classification, source, action, reason, status, created_at, execution_log) \
         VALUES ('info', 'flowai', 'noop_2', 'UNTRUSTED_REASON_APPROVED_2', 'approved', '2026-12-17 04:05:00', 'UNTRUSTED_EXEC_LOG_APPROVED_2')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pending_actions (classification, source, action, reason, status, created_at, execution_log) \
         VALUES ('critical', 'sentinel', 'ban_ip', 'UNTRUSTED_REASON_REJECTED', 'rejected', '2026-12-17 04:10:00', 'UNTRUSTED_EXEC_LOG_REJECTED')",
        [],
    )
    .unwrap();

    conn.execute(
        "INSERT INTO settings (id, ai_provider, ai_model, local_provider, local_model, claude_cli_enabled, codex_cli_enabled, gemini_acp_enabled, gemini_acp_agent, gemini_api_key, openai_api_key, anthropic_api_key) \
         VALUES (1, 'gemini', 'gemini-4-neon', 'ollama', 'qwen2.5:14b', 1, 0, 1, 'gemini', 'enc:v1:dGVzdGNpcGhlcnRleHQ=', 'enc:v1:', 'sk-ant-api03-RAWSECRETKEYVALUE1234567890')",
        [],
    )
    .unwrap();

    db_path
}

#[test]
fn inspect_full_json_and_human_all_seven_sections_without_secret_or_untrusted_text_leaks() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    // Ensure AES_MASTER_KEY is NOT required to detect encrypted API key presence.
    let prev_aes = std::env::var_os("AES_MASTER_KEY");
    std::env::remove_var("AES_MASTER_KEY");

    let tmp = TempTestDir::new("inspect-full");
    let db_path = seed_full_inspect_fixture(tmp.path());
    let root_str = tmp.path().to_string_lossy().to_string();
    let db_str = db_path.to_string_lossy().to_string();
    let transport = MockInspectTransport::healthy_default();

    let inv = parse_cli_args(["--json", "--root", &root_str, "inspect", "--db", &db_str]).unwrap();
    let env = execute_invocation(&inv, &transport);

    if let Some(val) = prev_aes {
        std::env::set_var("AES_MASTER_KEY", val);
    }

    assert_eq!(env.status, "ok", "{}", env.message);
    assert_eq!(env.exit_code, 0);
    assert_eq!(env.domain, "inspect");
    assert_eq!(env.action, "inspect");
    // `--json` mode MUST emit a concise single-line summary message, NOT a multi-line table.
    assert!(
        !env.message.contains('\n'),
        "JSON message must be single-line, got: {:?}",
        env.message
    );
    assert_eq!(
        env.message,
        "Host inspection complete: 7/7 ok",
        "inspect data: {}",
        serde_json::to_string_pretty(&env.data).unwrap()
    );

    let data = env.data.as_ref().expect("inspect data present");
    assert_eq!(data["schema_version"], 1);
    assert_eq!(data["summary"]["sections_requested"], 7);
    assert_eq!(data["summary"]["ok"], 7);
    assert_eq!(data["summary"]["degraded"], 0);
    assert_eq!(data["summary"]["unavailable"], 0);
    assert_eq!(data["summary"]["skipped"], 0);
    assert!(data["wal_sidecar_note"]
        .as_str()
        .unwrap()
        .contains("-shm/-wal"));

    // 1. host
    assert_eq!(data["host"]["status"], "ok");
    assert_eq!(
        data["host"]["data"]["cli_version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(data["host"]["data"]["runner_healthy"], true);
    assert_eq!(data["host"]["data"]["release_channel"], "nightly");
    #[cfg(unix)]
    assert_eq!(data["host"]["data"]["active_release"], "v4.1.0");
    assert_eq!(data["host"]["data"]["provision_state_version"], 2);
    assert_eq!(
        data["host"]["data"]["provision_completed_steps"],
        serde_json::json!(["checkroot", "logcheck", "makedirs"])
    );

    // 2. services
    assert_eq!(data["services"]["status"], "ok");
    let units = data["services"]["data"]["units"].as_array().unwrap();
    assert_eq!(units.len(), 3);
    for unit in units {
        assert_eq!(unit["active"], true);
        let summary = unit["status_summary"].as_str().unwrap();
        assert!(!summary.contains('\n'));
        assert!(summary.contains("active (running)"));
        assert!(!summary.contains("JOURNAL_LEAK_SENTINEL"));
    }

    // 3. packages
    assert_eq!(data["packages"]["status"], "ok");
    assert!(data["packages"]["data"]["catalog_count"].as_u64().unwrap() > 0);
    assert_eq!(data["packages"]["data"]["installed_count"], 2);
    assert_eq!(
        data["packages"]["data"]["installed_ids"],
        serde_json::json!(["radarr", "sonarr"])
    );
    assert_eq!(data["packages"]["data"]["retained_receipt_count"], 1);
    assert_eq!(data["packages"]["data"]["legacy_receipt_count"], 1);

    // 4. cluster
    assert_eq!(data["cluster"]["status"], "ok");
    assert_eq!(data["cluster"]["data"]["link_count"], 1);
    let link = &data["cluster"]["data"]["links"][0];
    assert_eq!(link["id"], "link-alpha");
    assert_eq!(link["name"], "storage-box");
    assert_eq!(link["state"], "active");
    assert_eq!(link["internal_state"], "active_unowned");
    assert_eq!(link["wg_peer_owned"], false);
    assert_eq!(link["rtt_ms"], 14.5);
    assert_eq!(link["consecutive_failures"], 2);
    assert!(link.get("last_error").is_none());
    assert!(link.get("wg_pubkey").is_none());
    assert!(link.get("inbound_token_hash").is_none());
    assert_eq!(data["cluster"]["data"]["wireguard"]["available"], true);
    assert_eq!(data["cluster"]["data"]["wireguard"]["interface"], "afpeer0");
    assert_eq!(data["cluster"]["data"]["wireguard"]["peer_count"], 1);

    // 5. actions
    assert_eq!(data["actions"]["status"], "ok");
    assert_eq!(data["actions"]["data"]["total_pending"], 55);
    assert_eq!(data["actions"]["data"]["cap"], 50);
    assert_eq!(data["actions"]["data"]["by_status"]["pending"], 55);
    assert_eq!(data["actions"]["data"]["by_status"]["approved"], 2);
    assert_eq!(data["actions"]["data"]["by_status"]["rejected"], 1);
    assert_eq!(data["actions"]["data"]["pending_by_source"]["sentinel"], 27);
    assert_eq!(data["actions"]["data"]["pending_by_source"]["flowai"], 28);
    let pending_items = data["actions"]["data"]["pending_items"].as_array().unwrap();
    assert_eq!(pending_items.len(), 50);
    for item in pending_items {
        assert!(item.get("reason").is_none());
        assert!(item.get("execution_log").is_none());
        assert!(item.get("id").is_some());
        assert!(item.get("classification").is_some());
        assert!(item.get("source").is_some());
        assert!(item.get("action").is_some());
        assert!(item.get("status").is_some());
        assert!(item.get("created_at").is_some());
    }

    // 6. flowai
    assert_eq!(data["flowai"]["status"], "ok");
    assert_eq!(data["flowai"]["data"]["ai_provider"], "gemini");
    assert_eq!(data["flowai"]["data"]["ai_model"], "gemini-4-neon");
    assert_eq!(data["flowai"]["data"]["local_provider"], "ollama");
    assert_eq!(data["flowai"]["data"]["local_model"], "qwen2.5:14b");
    assert_eq!(
        data["flowai"]["data"]["cli_providers"]["claude_cli_enabled"],
        true
    );
    assert_eq!(
        data["flowai"]["data"]["cli_providers"]["codex_cli_enabled"],
        false
    );
    assert_eq!(
        data["flowai"]["data"]["cli_providers"]["gemini_acp_enabled"],
        true
    );
    assert_eq!(
        data["flowai"]["data"]["cli_providers"]["gemini_acp_agent"],
        "gemini"
    );
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["gemini"],
        true
    );
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["openai"],
        false
    );
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["anthropic"],
        true
    );

    // 7. backups
    assert_eq!(data["backups"]["status"], "ok");
    assert_eq!(data["backups"]["data"]["count"], 1);
    assert_eq!(
        data["backups"]["data"]["latest"]["filename"],
        "aetherflow-backup-2026-12-17.tar.gz"
    );
    assert_eq!(
        data["backups"]["data"]["latest"]["created_at"],
        "2026-12-17T05:30:00Z"
    );
    assert_eq!(data["backups"]["data"]["latest"]["kind"], "archive");
    assert_eq!(data["backups"]["data"]["latest"]["size_bytes"], 19);

    // Verify ZERO forbidden untrusted free-text or secret strings appear in serialized JSON.
    let raw_json = serde_json::to_string(&env).unwrap();
    for forbidden in [
        "UNTRUSTED_REASON_PROMPT_INJECTION",
        "UNTRUSTED_EXEC_LOG_SECRET",
        "UNTRUSTED_REASON_APPROVED",
        "UNTRUSTED_EXEC_LOG_APPROVED",
        "SENSITIVE_PEER_LAST_ERROR_SHOULD_NOT_APPEAR",
        "SENSITIVE_AUDIT_DETAIL_SHOULD_NOT_APPEAR",
        "JOURNAL_LEAK_SENTINEL",
        "JOURNALSECRET",
        "ops@example.org",
        "dGVzdGNpcGhlcnRleHQ=",
        "sk-ant-api03-RAWSECRETKEYVALUE1234567890",
        TEST_LINK_TOKEN_HASH,
        TEST_WG_PUBKEY,
        "\"execution_log\"",
        "\"last_error\"",
        "\"detail\"",
    ] {
        assert!(
            !raw_json.contains(forbidden),
            "inspect JSON leaked forbidden substring {forbidden:?}"
        );
    }

    // Verify human mode renders a readable multi-line report with zero leaks as well.
    let human_inv = parse_cli_args(["--root", &root_str, "inspect", "--db", &db_str]).unwrap();
    let human_env = execute_invocation(&human_inv, &transport);
    assert_eq!(human_env.status, "ok");
    assert!(human_env.message.contains("[host] status=ok"));
    assert!(human_env.message.contains("[services] status=ok"));
    assert!(human_env.message.contains("[flowai] status=ok"));
    assert!(human_env.message.contains("WAL Note:"));
    assert!(!human_env
        .message
        .contains("sk-ant-api03-RAWSECRETKEYVALUE1234567890"));
}

#[test]
fn inspect_degrades_partially_when_runner_offline_and_db_missing_or_unreadable() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("inspect-partial-degrade");
    let root_str = tmp.path().to_string_lossy().to_string();
    let missing_db = tmp.path().join("var/lib/aetherflow/missing.sqlite");
    let missing_db_str = missing_db.to_string_lossy().to_string();
    let transport = MockInspectTransport::offline_eacces();

    let inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "inspect",
        "--db",
        &missing_db_str,
    ])
    .unwrap();
    let env = execute_invocation(&inv, &transport);

    // Overall command MUST exit 0 despite runner EACCES + missing DB!
    assert_eq!(env.status, "ok", "{}", env.message);
    assert_eq!(env.exit_code, 0);
    assert!(!env.message.contains('\n'));
    assert_eq!(
        env.message,
        "Host inspection complete: 2/7 ok, 1 degraded, 4 unavailable"
    );

    let data = env.data.as_ref().unwrap();
    assert_eq!(data["host"]["status"], "degraded");
    assert_eq!(data["host"]["data"]["runner_healthy"], false);
    assert!(data["host"]["data"]["runner_error"].is_string());

    assert_eq!(data["packages"]["status"], "ok");
    assert_eq!(data["backups"]["status"], "ok");

    for section in ["services", "cluster", "actions", "flowai"] {
        assert_eq!(
            data[section]["status"], "unavailable",
            "expected section {section} to be unavailable"
        );
        assert!(
            data[section]["reason"]
                .as_str()
                .is_some_and(|r| !r.is_empty()),
            "expected non-empty reason for unavailable section {section}"
        );
        assert!(data[section].get("data").is_none());
    }

    assert_eq!(data["summary"]["sections_requested"], 7);
    assert_eq!(data["summary"]["ok"], 2);
    assert_eq!(data["summary"]["degraded"], 1);
    assert_eq!(data["summary"]["unavailable"], 4);
    assert_eq!(data["summary"]["skipped"], 0);

    // Also verify unreadable (chmod 0000) DB degrades cleanly on non-root Unix runs.
    #[cfg(unix)]
    if !is_effective_root_user() {
        use std::os::unix::fs::PermissionsExt;
        let unreadable_db = tmp.path().join("var/lib/aetherflow/locked.sqlite");
        fs::create_dir_all(unreadable_db.parent().unwrap()).unwrap();
        fs::write(&unreadable_db, b"not-readable").unwrap();
        fs::set_permissions(&unreadable_db, fs::Permissions::from_mode(0o000)).unwrap();

        let locked_str = unreadable_db.to_string_lossy().to_string();
        let inv2 = parse_cli_args([
            "--json",
            "--root",
            &root_str,
            "inspect",
            "--db",
            &locked_str,
        ])
        .unwrap();
        let env2 = execute_invocation(&inv2, &transport);

        // Restore permissions before TempTestDir cleanup.
        let _ = fs::set_permissions(&unreadable_db, fs::Permissions::from_mode(0o600));

        assert_eq!(env2.status, "ok");
        assert_eq!(env2.exit_code, 0);
        let data2 = env2.data.as_ref().unwrap();
        for section in ["cluster", "actions", "flowai"] {
            assert_eq!(data2[section]["status"], "unavailable");
            assert!(data2[section]["reason"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("permission denied"));
        }
    }
}

#[test]
fn inspect_handles_minimal_legacy_sqlite_schema_without_failing() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("inspect-minimal-schema");
    let db_path = tmp.path().join("var/lib/aetherflow/minimal.sqlite");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (id INTEGER PRIMARY KEY, domain TEXT NOT NULL);
             INSERT INTO settings (id, domain) VALUES (1, 'aetherflow.local');",
        )
        .unwrap();
    }

    let root_str = tmp.path().to_string_lossy().to_string();
    let db_str = db_path.to_string_lossy().to_string();
    let transport = MockInspectTransport::healthy_default();

    let inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "inspect",
        "--section",
        "cluster,actions,flowai",
        "--db",
        &db_str,
    ])
    .unwrap();
    let env = execute_invocation(&inv, &transport);
    assert_eq!(env.status, "ok", "{}", env.message);
    let data = env.data.as_ref().unwrap();
    assert_eq!(data["cluster"]["status"], "ok");
    assert_eq!(data["cluster"]["data"]["link_count"], 0);
    assert_eq!(data["actions"]["status"], "ok");
    assert_eq!(data["actions"]["data"]["total_pending"], 0);
    assert_eq!(data["flowai"]["status"], "ok");
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["gemini"],
        false
    );
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["openai"],
        false
    );
    assert_eq!(
        data["flowai"]["data"]["api_keys_configured"]["anthropic"],
        false
    );
}

#[test]
fn inspect_section_filtering_repeatable_flags_and_validation_errors() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("inspect-sections");
    let db_path = seed_full_inspect_fixture(tmp.path());
    let root_str = tmp.path().to_string_lossy().to_string();
    let db_str = db_path.to_string_lossy().to_string();
    let transport = MockInspectTransport::healthy_default();

    // Comma-separated `--section host,actions`
    let inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "inspect",
        "--section",
        "host,actions",
        "--db",
        &db_str,
    ])
    .unwrap();
    let env = execute_invocation(&inv, &transport);
    assert_eq!(env.status, "ok", "{}", env.message);
    assert_eq!(env.message, "Host inspection complete: 2/2 ok");
    let data = env.data.as_ref().unwrap();
    assert!(data.get("host").is_some());
    assert!(data.get("actions").is_some());
    for omitted in ["services", "packages", "cluster", "flowai", "backups"] {
        assert!(
            data.get(omitted).is_none(),
            "unrequested section {omitted} should be omitted"
        );
    }
    assert!(
        transport.systemctl_calls.lock().unwrap().is_empty(),
        "services section was not requested and must not probe systemctl"
    );

    // Repeatable `-s host -s flowai`
    let inv2 = parse_cli_args([
        "--json", "--root", &root_str, "inspect", "-s", "host", "-s", "flowai", "--db", &db_str,
    ])
    .unwrap();
    let env2 = execute_invocation(&inv2, &transport);
    assert_eq!(env2.status, "ok");
    let data2 = env2.data.as_ref().unwrap();
    assert!(data2.get("host").is_some());
    assert!(data2.get("flowai").is_some());
    assert!(data2.get("actions").is_none());

    // Invalid section -> exit code 2
    let bad_sec = parse_cli_args(["inspect", "--section", "host,nonexistent"]).unwrap_err();
    assert_eq!(bad_sec.exit_code(), CliExitCode::UsageOrValidation);

    // Trailing comma / empty section -> exit code 2
    let empty_sec = parse_cli_args(["inspect", "--section", "host,"]).unwrap_err();
    assert_eq!(empty_sec.exit_code(), CliExitCode::UsageOrValidation);

    // Explicitly NO `af logs` command -> exit code 2
    let logs_err = parse_cli_args(["logs"]).unwrap_err();
    assert_eq!(logs_err.exit_code(), CliExitCode::UsageOrValidation);
}

#[test]
fn inspect_dry_run_validates_paths_without_opening_sqlite_or_creating_wal_sidecars() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("inspect-dry-run");
    let root_str = tmp.path().to_string_lossy().to_string();

    // Create a WAL-mode database, checkpoint and close it, then remove any leftover -shm/-wal files.
    let db_path = tmp.path().join("var/lib/aetherflow/aetherflow.sqlite");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE settings (id INTEGER PRIMARY KEY);
             INSERT INTO settings VALUES (1);
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
    }
    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", db_path.display()));
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&shm_path);
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());

    let db_str = db_path.to_string_lossy().to_string();
    let transport = MockInspectTransport::healthy_default();

    let inv = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "inspect",
        "--section",
        "host,actions,flowai",
        "--db",
        &db_str,
    ])
    .unwrap();
    let env = execute_invocation(&inv, &transport);

    assert_eq!(env.status, "ok", "{}", env.message);
    assert_eq!(env.exit_code, 0);
    assert!(!env.message.contains('\n'));
    let data = env.data.as_ref().unwrap();
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["db_path"], db_str);
    assert_eq!(
        data["sections"],
        serde_json::json!(["host", "actions", "flowai"])
    );
    assert!(data["socket_path"].is_string());
    assert!(data["wal_sidecar_note"]
        .as_str()
        .unwrap()
        .contains("-shm/-wal"));

    // Verify zero sidecar creation and zero runner socket calls!
    assert!(
        !wal_path.exists(),
        "dry-run must NOT create -wal sidecar file"
    );
    assert!(
        !shm_path.exists(),
        "dry-run must NOT create -shm sidecar file"
    );
    assert_eq!(*transport.health_calls.lock().unwrap(), 0);
    assert!(transport.systemctl_calls.lock().unwrap().is_empty());
    assert_eq!(*transport.peer_network_calls.lock().unwrap(), 0);

    // Also verify dry-run against a nonexistent DB file does not create the file.
    let nonexistent = tmp.path().join("var/lib/aetherflow/does-not-exist.sqlite");
    let nonexistent_str = nonexistent.to_string_lossy().to_string();
    let inv2 = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "inspect",
        "--db",
        &nonexistent_str,
    ])
    .unwrap();
    let env2 = execute_invocation(&inv2, &transport);
    assert_eq!(env2.status, "ok");
    assert!(!nonexistent.exists());
}

#[cfg(unix)]
#[test]
fn inspect_rejects_symlink_db_and_symlink_ancestors_under_isolated_root() {
    let _guard = ENV_TEST_LOCK.lock().unwrap();
    let tmp = TempTestDir::new("inspect-symlink-escape");
    let root_dir = tmp.path().join("isolated-root");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(root_dir.join("var/lib/aetherflow")).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    let outside_db = outside_dir.join("secret.sqlite");
    {
        let conn = Connection::open(&outside_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (id INTEGER PRIMARY KEY, gemini_api_key TEXT);
             INSERT INTO settings VALUES (1, 'enc:v1:outside');",
        )
        .unwrap();
    }

    // 1. Symlinked DB file pointing outside `--root`
    let symlink_db = root_dir.join("var/lib/aetherflow/escape.sqlite");
    std::os::unix::fs::symlink(&outside_db, &symlink_db).unwrap();

    let root_str = root_dir.to_string_lossy().to_string();
    let symlink_db_str = symlink_db.to_string_lossy().to_string();
    let transport = MockInspectTransport::healthy_default();

    for extra_dry_run in [false, true] {
        let mut args = vec!["--json", "--root", &root_str];
        if extra_dry_run {
            args.push("--dry-run");
        }
        args.extend(["inspect", "--db", &symlink_db_str]);
        let inv = parse_cli_args(args).unwrap();
        let env = execute_invocation(&inv, &transport);
        assert_eq!(
            env.status, "error",
            "symlinked --db must be rejected (dry_run={extra_dry_run})"
        );
        assert_eq!(
            env.exit_code,
            CliExitCode::UsageOrValidation.as_i32(),
            "expected exit code 2 for symlink escape, got {}: {}",
            env.exit_code,
            env.message
        );
    }

    // 2. Symlinked ancestor directory inside `--root` pointing outside `--root`
    let symlink_dir = root_dir.join("var/lib/linked_dir");
    std::os::unix::fs::symlink(&outside_dir, &symlink_dir).unwrap();
    let via_symlink_dir = symlink_dir.join("secret.sqlite");
    let via_symlink_dir_str = via_symlink_dir.to_string_lossy().to_string();

    let inv_dir = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "inspect",
        "--db",
        &via_symlink_dir_str,
    ])
    .unwrap();
    let env_dir = execute_invocation(&inv_dir, &transport);
    assert_eq!(env_dir.status, "error");
    assert_eq!(env_dir.exit_code, CliExitCode::UsageOrValidation.as_i32());

    // 3. Direct path lexically outside `--root`
    let outside_db_str = outside_db.to_string_lossy().to_string();
    let inv_outside = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "inspect",
        "--db",
        &outside_db_str,
    ])
    .unwrap();
    let env_outside = execute_invocation(&inv_outside, &transport);
    assert_eq!(env_outside.status, "error");
    assert_eq!(
        env_outside.exit_code,
        CliExitCode::UsageOrValidation.as_i32()
    );
}

#[test]
fn help_json_capability_catalog_covers_general_and_inspect_topics_and_all_exit_codes() {
    let transport = MockInspectTransport::default();

    // 1. `af help --json` (general topic)
    let inv = parse_cli_args(["help", "--json"]).unwrap();
    let env = execute_invocation(&inv, &transport);
    assert_eq!(env.status, "ok");
    assert_eq!(env.exit_code, 0);
    assert!(
        env.message.contains(env!("CARGO_PKG_VERSION")),
        "general help text must use CARGO_PKG_VERSION"
    );
    assert!(env.message.contains("inspect"));

    let data = env.data.as_ref().expect("help catalog data");
    assert_eq!(data["topic"], "general");
    assert_eq!(data["binary"], "af");
    assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));

    let global_flags = data["global_flags"].as_array().unwrap();
    let flag_names: Vec<&str> = global_flags
        .iter()
        .map(|f| f["flag"].as_str().unwrap())
        .collect();
    for expected_flag in [
        "--json",
        "--socket",
        "--root",
        "--dry-run",
        "--help",
        "--version",
    ] {
        assert!(
            flag_names.contains(&expected_flag),
            "missing global flag {expected_flag} in help catalog"
        );
    }

    let commands = data["commands"].as_array().unwrap();
    let domain_names: Vec<&str> = commands
        .iter()
        .map(|c| c["domain"].as_str().unwrap())
        .collect();
    for expected_domain in [
        "inspect",
        "package",
        "service",
        "quota",
        "sandbox",
        "release",
        "backup",
        "provision",
        "maintenance",
        "hosts",
        "cluster",
        "health",
    ] {
        assert!(
            domain_names.contains(&expected_domain),
            "missing domain {expected_domain} in help catalog"
        );
    }
    assert!(
        !domain_names.contains(&"logs"),
        "af logs must NOT be present in the capability catalog"
    );
    for cmd in commands {
        assert!(cmd["aliases"].is_array());
        assert!(cmd["summary"].is_string());
        assert!(cmd["read_only"].is_boolean());
        assert!(cmd["mutates_host"].is_boolean());
        assert!(cmd["subcommands"].is_array());
    }

    let exit_codes = data["exit_codes"].as_array().unwrap();
    assert_eq!(exit_codes.len(), CliExitCode::ALL.len());
    for (idx, variant) in CliExitCode::ALL.iter().enumerate() {
        assert_eq!(exit_codes[idx]["code"], variant.as_i32());
        assert_eq!(exit_codes[idx]["slug"], variant.code_slug());
        assert_eq!(exit_codes[idx]["meaning"], variant.meaning());
    }

    // 2. `af help inspect --json` (filtered topic) and `af inspect --help --json`
    for args in [
        vec!["help", "inspect", "--json"],
        vec!["inspect", "--help", "--json"],
    ] {
        let inv_inspect = parse_cli_args(args).unwrap();
        let env_inspect = execute_invocation(&inv_inspect, &transport);
        assert_eq!(env_inspect.status, "ok");
        let inspect_data = env_inspect.data.as_ref().unwrap();
        assert_eq!(inspect_data["topic"], "inspect");
        let inspect_cmds = inspect_data["commands"].as_array().unwrap();
        assert_eq!(inspect_cmds.len(), 1);
        assert_eq!(inspect_cmds[0]["domain"], "inspect");
        assert_eq!(inspect_cmds[0]["read_only"], true);
        assert_eq!(inspect_cmds[0]["mutates_host"], false);
        assert_eq!(
            inspect_data["exit_codes"].as_array().unwrap().len(),
            CliExitCode::ALL.len()
        );
    }
}

#[test]
fn shared_redactor_scrubs_emails_provider_keys_wg_keys_pairing_and_bearer_tokens() {
    // Construct synthetic test fixtures dynamically so static secret scanners do not flag unit tests.
    let synth_openai = ["sk-proj-", "1234567890", "abcdef123456"].concat();
    let synth_anthropic = ["sk-ant-api03-", "abcdefghij", "klmnop1234"].concat();
    let synth_gemini = ["AIzaSyD", "1234567890", "abcdefghijk"].concat();
    let synth_ghp = ["ghp_", "1234567890", "abcdefghij1234"].concat();
    let synth_gho = ["gho_", "1234567890", "abcdefghij1234"].concat();
    let synth_ghu = ["ghu_", "1234567890", "abcdefghij1234"].concat();
    let synth_ghs = ["ghs_", "1234567890", "abcdefghij1234"].concat();
    let synth_ghr = ["ghr_", "1234567890", "abcdefghij1234"].concat();
    let synth_pair = ["afpair1:", "secretPairPayload", "_987-xyz="].concat();
    let synth_bearer = ["topsecret", "bearer", "999"].concat();

    let raw = format!(
        "owner=alice.ops+alert@example.com backup=bob@sub.domain.org \
         openai={synth_openai} \
         anthropic={synth_anthropic} \
         gemini={synth_gemini} \
         github_pat={synth_ghp} \
         github_oauth={synth_gho} \
         github_user={synth_ghu} \
         github_srv={synth_ghs} \
         github_ref={synth_ghr} \
         wg={TEST_WG_PRIVKEY} \
         pair={synth_pair} \
         Authorization: Bearer {synth_bearer} \
         hex={TEST_LINK_TOKEN_HASH} \
         safe_disk=disk-12345678901234567890"
    );

    let exact = vec!["exact-secret-value-42".to_string()];
    let redacted = redact_diagnostic_secrets(&format!("{raw} exact-secret-value-42"), &exact);

    for leaked in [
        "alice.ops+alert@example.com",
        "bob@sub.domain.org",
        synth_openai.as_str(),
        synth_anthropic.as_str(),
        synth_gemini.as_str(),
        synth_ghp.as_str(),
        synth_gho.as_str(),
        synth_ghu.as_str(),
        synth_ghs.as_str(),
        synth_ghr.as_str(),
        TEST_WG_PRIVKEY,
        synth_pair.as_str(),
        synth_bearer.as_str(),
        TEST_LINK_TOKEN_HASH,
        "exact-secret-value-42",
    ] {
        assert!(
            !redacted.contains(leaked),
            "redactor failed to scrub {leaked:?} from: {redacted}"
        );
    }

    assert!(redacted.contains("[REDACTED]"));
    // Non-secret word ending in `sk-` must NOT be mangled.
    assert!(
        redacted.contains("safe_disk=disk-12345678901234567890"),
        "benign token was falsely redacted: {redacted}"
    );

    // Verify `redact_text` convenience wrapper handles bare Bearer + email while preserving systemd template units.
    let bare = redact_text(
        "Bearer mySecretToken123 contact dev@aetherflow.test \
         Job for wg-quick@afpeer0.service failed; systemctl restart wg-quick@wg0.service user@1000.service",
    );
    assert!(!bare.contains("mySecretToken123"));
    assert!(!bare.contains("dev@aetherflow.test"));
    assert!(bare.contains("Bearer [REDACTED]"));
    assert!(
        bare.contains("wg-quick@afpeer0.service"),
        "systemd WireGuard peer unit must not be redacted: {bare}"
    );
    assert!(
        bare.contains("wg-quick@wg0.service"),
        "systemd WireGuard unit must not be redacted: {bare}"
    );
    assert!(
        bare.contains("user@1000.service"),
        "systemd user template unit must not be redacted: {bare}"
    );
}
