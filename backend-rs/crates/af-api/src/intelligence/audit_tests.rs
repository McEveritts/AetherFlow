use super::ai_providers::{call_anthropic_api, call_openai_compatible_api};
use super::flowai::{run_chat_session, test_ai_connection};
use super::mediaflow::{
    approve_mediaflow_item, collect_mediaflow_files, decline_mediaflow_item, get_mediaflow_queue,
    scan_directory_for_mediaflow,
};
use super::scan_cursor::validate_mediaflow_directory;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{Json, Response};
use rusqlite::params;
use std::env;
use std::path::PathBuf;

struct ScanFixture(PathBuf);

impl ScanFixture {
    fn new() -> Self {
        let path = env::temp_dir().join(format!("af-mediaflow-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(path.join("library/nested")).unwrap();
        std::fs::create_dir_all(path.join("library-other")).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for ScanFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn custom_ai_clients_do_not_forward_credentials_on_redirect() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let visited = Arc::new(AtomicUsize::new(0));
    let observed = visited.clone();
    let server = tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|| async { axum::response::Redirect::temporary("/capture") }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async { axum::response::Redirect::temporary("/capture") }),
            )
            .route(
                "/capture",
                axum::routing::any(move || {
                    let observed = observed.clone();
                    async move {
                        observed.fetch_add(1, Ordering::SeqCst);
                        "unexpected redirect"
                    }
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let base = format!("http://{address}");
    assert!(
        call_anthropic_api(&base, "fixture-only", "model", "", &[], "hello")
            .await
            .is_err()
    );
    assert!(
        call_openai_compatible_api(&base, "fixture-only", "model", "", &[], "hello")
            .await
            .is_err()
    );
    assert_eq!(visited.load(Ordering::SeqCst), 0);
    server.abort();
    assert!(call_anthropic_api(
        "file:///tmp/unused",
        "fixture-only",
        "model",
        "",
        &[],
        "hello"
    )
    .await
    .is_err());
}

#[test]
fn mediaflow_paths_enforce_canonical_root_boundaries() {
    let fixture = ScanFixture::new();
    let root = fixture.0.join("library");
    let roots = vec![root.clone()];
    assert_eq!(validate_mediaflow_directory(&root, &roots).unwrap(), root);
    assert!(validate_mediaflow_directory(&root.join("nested"), &roots).is_ok());
    for path in [
        root.join("../library-other"),
        fixture.0.join("library-other"),
    ] {
        assert_eq!(
            validate_mediaflow_directory(&path, &roots).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        validate_mediaflow_directory(&root, &[]).unwrap_err().0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        validate_mediaflow_directory(&root.join("missing"), &roots)
            .unwrap_err()
            .0,
        StatusCode::BAD_REQUEST
    );
    std::fs::write(root.join("video.mp4"), []).unwrap();
    assert_eq!(
        validate_mediaflow_directory(&root.join("video.mp4"), &roots)
            .unwrap_err()
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[cfg(unix)]
#[test]
fn mediaflow_rejects_symlink_escapes_and_skips_cycles() {
    let fixture = ScanFixture::new();
    let root = fixture.0.join("library");
    let outside = fixture.0.join("library-other");
    std::fs::write(outside.join("secret.mp4"), []).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.mp4"), root.join("linked.mp4")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("nested/cycle")).unwrap();
    assert_eq!(
        validate_mediaflow_directory(&root.join("escape"), std::slice::from_ref(&root))
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    let mut files = Vec::new();
    collect_mediaflow_files(&root, &root, 0, &mut files);
    assert!(files.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn mediaflow_scan_approve_rescan_decline_and_legacy_upgrade_end_to_end() {
    let name =
        "intelligence::audit_tests::mediaflow_scan_approve_rescan_decline_and_legacy_upgrade_end_to_end";
    if env::var("AF_MEDIAFLOW_API_E2E_CHILD").as_deref() != Ok(name) {
        crate::test_subprocess::run_exact_test(name, "AF_MEDIAFLOW_API_E2E_CHILD", name);
        return;
    }
    use http_body_util::BodyExt;
    use std::os::unix::fs::PermissionsExt;

    async fn read_json(resp: Response) -> (StatusCode, serde_json::Value) {
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    let root = env::temp_dir().join(format!("af-mf-api-e2e-{}", uuid::Uuid::new_v4()));
    let media = root.join("media");
    let bin = root.join("bin");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let canon_media = media.canonicalize().unwrap();

    let db_path = root.join("aetherflow.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db_path);
    }
    env::set_var("AF_ALLOWED_FS_ROOTS", &canon_media);
    env::set_var("AETHERFLOW_SKIP_ENV_FILES", "1");

    // Fake ffprobe reads the pinned fd/path and reports h264 JSON.
    let fake_ffprobe = bin.join("ffprobe");
    std::fs::write(
        &fake_ffprobe,
        "#!/bin/sh\nset -eu\nin=\"\"\nfor arg in \"$@\"; do in=\"$arg\"; done\nin_path=\"${in#file:}\"\nsz=$(wc -c < \"$in_path\" | tr -d ' ')\nprintf '{\"streams\":[{\"codec_type\":\"video\",\"codec_name\":\"h264\"}],\"format\":{\"size\":\"%s\"}}\\n' \"$sz\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_ffprobe, std::fs::Permissions::from_mode(0o755)).unwrap();
    env::set_var(
        "PATH",
        format!("{}:{}", bin.display(), env::var("PATH").unwrap()),
    );

    // 0. Seed a pre-v24 legacy DB with `file_path TEXT UNIQUE NOT NULL` and a legacy PENDING_APPROVAL row.
    let legacy_file = canon_media.join("legacy.mp4");
    std::fs::write(&legacy_file, b"legacy-h264-fixture-01").unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE schema_versions (
                version INTEGER PRIMARY KEY,
                description TEXT NOT NULL,
                applied_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            CREATE TABLE mediaflow_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT UNIQUE NOT NULL,
                status TEXT DEFAULT 'PENDING_APPROVAL',
                original_codec TEXT DEFAULT '',
                original_size INTEGER DEFAULT 0,
                new_codec TEXT DEFAULT '',
                new_size INTEGER DEFAULT 0,
                error_log TEXT DEFAULT '',
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );"#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mediaflow_queue (id, file_path, status, original_codec, original_size) VALUES (1, ?1, 'PENDING_APPROVAL', 'h264', 22)",
            params![legacy_file.to_string_lossy().to_string()],
        )
        .unwrap();
    }

    // Upgrade via normal init_db() path.
    af_db::init_db().unwrap();

    // Approving legacy row without identity must fail closed with 409 and transition to NEEDS_RESCAN.
    let (legacy_status, legacy_body) =
        read_json(approve_mediaflow_item(Path("1".to_string()), axum::body::Bytes::new()).await)
            .await;
    assert_eq!(legacy_status, StatusCode::CONFLICT);
    assert_eq!(legacy_body["code"], "NEEDS_RESCAN");

    // 1. Add a normal media fixture and run scan_directory_for_mediaflow.
    let episode = canon_media.join("episode.mp4");
    std::fs::write(&episode, b"episode-v1-bytes-12345").unwrap();

    scan_directory_for_mediaflow(&canon_media, None, true)
        .await
        .unwrap();

    let (q_status, q_body) = read_json(get_mediaflow_queue().await).await;
    assert_eq!(q_status, StatusCode::OK);
    let items = q_body.as_array().unwrap();
    let ep_row = items
        .iter()
        .find(|item| item["filePath"] == episode.to_string_lossy().as_ref())
        .expect("episode.mp4 should be enqueued");
    assert_eq!(ep_row["status"], "PENDING_APPROVAL");
    assert_eq!(ep_row["identityBound"], true);
    let fp_v1 = ep_row["sourceFingerprint"].as_str().unwrap().to_string();
    assert!(fp_v1.starts_with("v1:sha256:"));
    let ep_id_v1 = ep_row["id"].as_i64().unwrap();

    // Legacy file should also have been recovered into a fresh identity-bound PENDING_APPROVAL row.
    let legacy_refreshed = items
        .iter()
        .find(|item| {
            item["filePath"] == legacy_file.to_string_lossy().as_ref()
                && item["status"] == "PENDING_APPROVAL"
        })
        .expect("legacy.mp4 should be recovered by re-scan");
    assert_eq!(legacy_refreshed["identityBound"], true);
    assert_ne!(legacy_refreshed["id"].as_i64().unwrap(), 1);

    // 2. Modify episode.mp4 IN PLACE (exact same length, different bytes) before approval -> 409 SOURCE_CHANGED + NEEDS_RESCAN.
    std::fs::write(&episode, b"episode-v2-bytes-99999").unwrap();
    let approve_v1_body =
        axum::body::Bytes::from(serde_json::json!({ "sourceFingerprint": fp_v1 }).to_string());
    let (drift_status, drift_body) =
        read_json(approve_mediaflow_item(Path(ep_id_v1.to_string()), approve_v1_body).await).await;
    assert_eq!(drift_status, StatusCode::CONFLICT);
    assert_eq!(drift_body["code"], "SOURCE_CHANGED");

    // 3. Re-scan supersedes stale NEEDS_RESCAN row and creates fresh PENDING_APPROVAL row bound to v2.
    scan_directory_for_mediaflow(&canon_media, None, true)
        .await
        .unwrap();
    let (_, q_body2) = read_json(get_mediaflow_queue().await).await;
    let ep_row_v2 = q_body2
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["filePath"] == episode.to_string_lossy().as_ref()
                && item["status"] == "PENDING_APPROVAL"
        })
        .expect("episode.mp4 v2 should be enqueued after re-scan");
    let ep_id_v2 = ep_row_v2["id"].as_i64().unwrap();
    let fp_v2 = ep_row_v2["sourceFingerprint"].as_str().unwrap().to_string();
    assert_ne!(ep_id_v2, ep_id_v1);
    assert_ne!(fp_v2, fp_v1);

    // 4. Approving with a mismatched UI fingerprint returns 409 without mutating PENDING_APPROVAL.
    let wrong_fp_body =
        axum::body::Bytes::from(serde_json::json!({ "sourceFingerprint": fp_v1 }).to_string());
    let (mismatch_status, mismatch_body) =
        read_json(approve_mediaflow_item(Path(ep_id_v2.to_string()), wrong_fp_body).await).await;
    assert_eq!(mismatch_status, StatusCode::CONFLICT);
    assert_eq!(mismatch_body["code"], "IDENTITY_MISMATCH");

    // 5. Approving with matching fingerprint transitions atomically to APPROVED.
    let ok_fp_body =
        axum::body::Bytes::from(serde_json::json!({ "sourceFingerprint": fp_v2 }).to_string());
    let mut progress = af_services::subscribe_mediaflow_progress();
    let (ok_status, ok_body) =
        read_json(approve_mediaflow_item(Path(ep_id_v2.to_string()), ok_fp_body).await).await;
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(ok_body["status"], "APPROVED");
    assert_eq!(ok_body["sourceFingerprint"], fp_v2);
    // The job is only queued, so the approval must not end the live progress stream.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let approval_event = progress.try_recv().expect("approval announces the job");
    assert!(approval_event.contains("approved and queued"));
    assert!(!crate::storage::is_terminal_deploy_event(&approval_event));
    let extra_event = progress.try_recv();
    assert!(
        extra_event.is_err(),
        "approval sent a second event: {extra_event:?}"
    );

    // 6. Declining an APPROVED job cancels it cleanly to DECLINED.
    let (dec_status, dec_body) =
        read_json(decline_mediaflow_item(Path(ep_id_v2.to_string())).await).await;
    assert_eq!(dec_status, StatusCode::OK);
    assert_eq!(dec_body["status"], "DECLINED");

    // 7. Re-scanning unchanged episode.mp4 must NOT re-enqueue the declined file.
    scan_directory_for_mediaflow(&canon_media, None, true)
        .await
        .unwrap();
    let (_, q_body3) = read_json(get_mediaflow_queue().await).await;
    assert!(
        !q_body3
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["filePath"] == episode.to_string_lossy().as_ref()),
        "unchanged declined file must not be re-enqueued"
    );

    // 8. Replacing episode.mp4 with a genuinely new file at the old path and re-scanning enqueues a new candidate!
    let swap_path = canon_media.join("episode.mp4.new");
    std::fs::write(&swap_path, b"genuinely-new-episode-v3-payload").unwrap();
    std::fs::rename(&swap_path, &episode).unwrap();
    scan_directory_for_mediaflow(&canon_media, None, true)
        .await
        .unwrap();
    let (_, q_body4) = read_json(get_mediaflow_queue().await).await;
    let ep_row_v3 = q_body4
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["filePath"] == episode.to_string_lossy().as_ref()
                && item["status"] == "PENDING_APPROVAL"
        })
        .expect("genuinely new file at old declined path must be enqueued");
    assert_ne!(ep_row_v3["id"].as_i64().unwrap(), ep_id_v2);
    assert_ne!(ep_row_v3["sourceFingerprint"].as_str().unwrap(), fp_v2);

    let _ = std::fs::remove_dir_all(&root);
}

pub(super) fn init_ai_test_settings() {
    crate::plugins::tests::ensure_shared_test_db();
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE settings SET gemini_api_key = '', openai_api_key = '', anthropic_api_key = '', \
             anthropic_endpoint = '', lm_studio_endpoint = 'http://localhost:1234', \
             ollama_endpoint = 'http://localhost:11434', ai_model = 'gemini-4-argon' WHERE id = 1",
            [],
        )
        .unwrap();
}

#[tokio::test]
async fn esc04_flowai_self_target_guard_default_port_and_cloud_rbac() {
    use super::ai_providers::{is_self_target_ai_endpoint_with, DEFAULT_ANTHROPIC_LOCAL_ENDPOINT};
    use crate::auth::AuthUser;
    use axum::http::{header, Method};
    use tower::ServiceExt;

    assert_eq!(DEFAULT_ANTHROPIC_LOCAL_ENDPOINT, "http://127.0.0.1:8081");

    // 1. Self-target detection across loopback, IPv4-mapped IPv6, unspecified, BIND_ADDR, and implicit ports.
    for blocked in [
        "http://localhost:8080",
        "http://LOCALHOST:8080/v1",
        "http://127.0.0.1:8080",
        "http://127.0.0.2:8080",
        "http://[::1]:8080",
        "http://[::ffff:127.0.0.1]:8080",
        "http://0.0.0.0:8080",
        "http://[::]:8080",
    ] {
        assert!(
            is_self_target_ai_endpoint_with(blocked, 8080, None),
            "expected self-target rejection for {blocked}"
        );
    }
    assert!(!is_self_target_ai_endpoint_with(
        DEFAULT_ANTHROPIC_LOCAL_ENDPOINT,
        8080,
        None
    ));
    assert!(is_self_target_ai_endpoint_with(
        "http://localhost",
        80,
        None
    ));
    assert!(is_self_target_ai_endpoint_with(
        "https://127.0.0.1",
        443,
        None
    ));
    assert!(is_self_target_ai_endpoint_with(
        "http://192.168.1.50:9090",
        9090,
        Some("192.168.1.50")
    ));
    assert!(!is_self_target_ai_endpoint_with(
        "http://192.168.1.50:9091",
        9090,
        Some("192.168.1.50")
    ));

    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    init_ai_test_settings();
    std::env::remove_var("PORT");
    std::env::remove_var("BIND_ADDR");
    std::env::remove_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS");

    let admin = AuthUser {
        user_id: 940,
        username: "esc04-admin".into(),
        role: "admin".into(),
        jti: String::new(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };
    let non_admin = AuthUser {
        user_id: 941,
        username: "esc04-user".into(),
        role: "user".into(),
        jti: String::new(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };

    // 2. Save-time settings validation rejects self-target URLs with 400 AI_SELF_TARGET_REJECTED.
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO users (id, username, role) VALUES (940, 'esc04-admin', 'admin')",
            [],
        )
        .unwrap();
    }
    let mut hdrs = axum::http::HeaderMap::new();
    hdrs.insert(header::USER_AGENT, "esc04-ua".parse().unwrap());
    let (admin_jwt, admin_claims) = crate::auth::create_standard_jwt(940, &hdrs).unwrap();
    af_db::get_conn()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO active_sessions (jti, user_id, ip_address, user_agent, last_active, expires_at) VALUES (?1, 940, '127.0.0.1', 'esc04-ua', datetime('now'), datetime('now', '+1 hour'))",
            [&admin_claims.jti],
        )
        .unwrap();
    let app = crate::routes::build_router();
    for bad_ep in [
        "http://127.0.0.1:8080",
        "http://localhost:8080",
        "http://0.0.0.0:8080",
        "http://[::1]:8080",
    ] {
        let payload = serde_json::json!({
            "aiModel": "gemini-4-argon",
            "localProvider": "anthropic-local",
            "localModel": "qwen2.5-coder:7b",
            "systemPrompt": "",
            "language": "en",
            "timezone": "UTC",
            "updateChannel": "stable",
            "defaultDashboard": "overview",
            "setupCompleted": true,
            "baseDomain": "",
            "geminiApiKey": "",
            "openaiApiKey": "",
            "lmStudioEndpoint": "",
            "ollamaEndpoint": "",
            "anthropicApiKey": "",
            "anthropicEndpoint": bad_ep,
        });
        let req = axum::http::Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/admin/settings")
            .header(header::HOST, "127.0.0.1:8080")
            .header(header::USER_AGENT, "esc04-ua")
            .header(header::AUTHORIZATION, format!("Bearer {admin_jwt}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(payload.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "save {bad_ep}");
        let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("AI_SELF_TARGET_REJECTED"),
            "save {bad_ep}: {}",
            String::from_utf8_lossy(&body)
        );
    }

    // 3. Probe-time test_ai_connection rejects self-target URLs with 400 AI_SELF_TARGET_REJECTED.
    let probe_resp = test_ai_connection(
        axum::Extension(admin.clone()),
        Json(af_models::ai_models::TestAiConnectionRequest {
            provider: Some("anthropic-local".into()),
            endpoint: Some("http://[::ffff:127.0.0.1]:8080".into()),
            model: Some("qwen2.5-coder:7b".into()),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(probe_resp.status(), StatusCode::BAD_REQUEST);
    let probe_body = axum::body::to_bytes(probe_resp.into_body(), 4096)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&probe_body).contains("AI_SELF_TARGET_REJECTED"));

    // 4. Outbound chat dispatch rejects stored self-target URLs with 400 AI_SELF_TARGET_REJECTED.
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE settings SET ollama_endpoint = 'http://localhost:8080' WHERE id = 1",
            [],
        )
        .unwrap();
    let chat_self = run_chat_session(
        Some(admin.clone()),
        true,
        "",
        "",
        "",
        "llama3.2",
        "ollama",
        vec![],
        "hi".to_string(),
    )
    .await;
    assert_eq!(chat_self.status(), StatusCode::BAD_REQUEST);
    let chat_self_body = axum::body::to_bytes(chat_self.into_body(), 4096)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&chat_self_body).contains("AI_SELF_TARGET_REJECTED"));

    // 5. Paid cloud provider dispatch is admin-only by default (403 AI_PROVIDER_ADMIN_ONLY).
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE settings SET anthropic_endpoint = '', anthropic_api_key = 'sk-cloud-key' WHERE id = 1",
            [],
        )
        .unwrap();
    for (provider, model) in [
        ("openai", "gpt-4o"),
        ("gemini", "gemini-4-argon"),
        ("anthropic", "claude-sonnet-5-5"),
    ] {
        let resp = run_chat_session(
            Some(non_admin.clone()),
            true,
            "",
            "",
            "",
            model,
            provider,
            vec![],
            "hello".to_string(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{provider}/{model}");
        let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("AI_PROVIDER_ADMIN_ONLY"),
            "{provider}: {}",
            String::from_utf8_lossy(&body)
        );
    }

    // 6. AF_AI_ALLOW_USER_CLOUD_PROVIDERS parses 1 / true / TRUE case-insensitively and rejects false.
    std::env::set_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS", "false");
    let still_blocked = run_chat_session(
        Some(non_admin.clone()),
        true,
        "",
        "",
        "",
        "gpt-4o",
        "openai",
        vec![],
        "hello".to_string(),
    )
    .await;
    assert_eq!(still_blocked.status(), StatusCode::FORBIDDEN);

    for truthy in ["1", "true", "TRUE"] {
        std::env::set_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS", truthy);
        let allowed_attempt = run_chat_session(
            Some(non_admin.clone()),
            true,
            "",
            "",
            "",
            "gpt-4o",
            "openai",
            vec![],
            "hello".to_string(),
        )
        .await;
        assert_ne!(
            allowed_attempt.status(),
            StatusCode::FORBIDDEN,
            "truthy={truthy} must permit non-admin cloud dispatch"
        );
    }
    std::env::remove_var("AF_AI_ALLOW_USER_CLOUD_PROVIDERS");
}
