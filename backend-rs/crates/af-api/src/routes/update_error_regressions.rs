use super::*;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use std::os::unix::fs::PermissionsExt;
use tower::ServiceExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_and_historical_update_diagnostics_never_reach_status_consumers() {
    let name = "routes::update_error_regressions::raw_and_historical_update_diagnostics_never_reach_status_consumers";
    if env::var("AF_UPDATE_ERROR_CHILD").as_deref() != Ok(name) {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("AF_UPDATE_ERROR_CHILD", name)
            .status()
            .unwrap()
            .success());
        return;
    }
    let root = env::temp_dir().join(format!("ue-{}", &uuid::Uuid::new_v4().to_string()[..8]));
    fs::create_dir_all(root.join("install")).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    for key in [
        "AETHERFLOW_FS_ROOT",
        "AETHERFLOW_CONFIG_ROOT",
        "AETHERFLOW_RELEASE_ROOT",
    ] {
        env::set_var(key, &root);
    }
    let db = root.join("fixture.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db);
    }
    env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    env::set_var("AETHERFLOW_SKIP_ENV_FILES", "1");
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", root.join("packages.json"));
    env::set_var(
        "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
        root.join("automation.json"),
    );
    env::set_var(
        "PATH",
        format!(
            "{}:{}",
            root.join("bin").display(),
            env::var("PATH").unwrap()
        ),
    );
    let command = root.join("bin/systemctl");
    fs::write(
        &command,
        "#!/bin/sh\ntest \"$1\" = show || exit 99\nprintf 'ActiveState=active\\nSubState=running\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("install/.fixture.lock"), "installed").unwrap();
    fs::write(
        root.join("packages.json"),
        r#"[{"name":"fixture","label":"Fixture","description":"isolated fixture","category":"test","service_type":"systemd","service_name":"fixture","lock_file":"/install/.fixture.lock"}]"#,
    )
    .unwrap();
    fs::write(
        root.join("automation.json"),
        r#"{"fixture":{"update_source":"command","version_command":["/bin/sh","-c","printf 'SYNTHETIC_PRIVATE_DIAGNOSTIC /etc/private/config' >&2; exit 27"]}}"#,
    )
    .unwrap();
    af_db::init_db().unwrap();
    af_services::initialize_package_jobs(rusqlite::Connection::open(&db).unwrap()).unwrap();
    let conn = af_db::get_conn().unwrap();
    conn.execute(
        "INSERT INTO users(id,username,role) VALUES(1,'status-viewer','user')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO app_updates(package_name,installed_version,latest_version,update_available,last_error) VALUES('fixture','1.0','1.1',1,'SYNTHETIC_PRIVATE_DIAGNOSTIC /etc/private/config')",
        [],
    )
    .unwrap();
    drop(conn);
    let (token, _) = crate::auth::create_standard_jwt(1, &HeaderMap::new()).unwrap();
    let router = build_router();

    // 1. Unauthenticated /api/v1/public/marketplace redacts update_error completely.
    let unauth_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/public/marketplace")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::OK);
    let unauth_body = to_bytes(unauth_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let unauth_text = String::from_utf8(unauth_body.to_vec()).unwrap();
    assert!(!unauth_text.contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
    assert!(!unauth_text.contains("/etc/private/config"));
    assert!(!unauth_text.contains("Update status could not be confirmed"));

    // 2. Authenticated status consumers receive sanitized public_update_error, never raw diagnostics.
    for path in ["/api/v1/public/marketplace", "/api/v1/auth/services"] {
        let request = Request::builder()
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            !text.contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"),
            "{path}: {text}"
        );
        assert!(!text.contains("/etc/private/config"), "{path}: {text}");
        assert!(
            text.contains("Update status could not be confirmed"),
            "{path}: {text}"
        );
    }
    let record = af_services::workers::refresh_package_update_by_id("fixture")
        .await
        .unwrap();
    assert_eq!(
        record.error,
        "Installed version could not be confirmed; Latest version could not be confirmed"
    );
    let persisted: String = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT last_error FROM app_updates WHERE package_name='fixture'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(persisted, record.error);
    let response = build_single_package_update_response(
        "fixture",
        Some(af_services::workers::PackageUpdateRecord {
            error: "SYNTHETIC_PRIVATE_DIAGNOSTIC".into(),
            ..record
        }),
    );
    assert_eq!(
        response["last_error"],
        "Update status could not be confirmed"
    );
    assert!(!response
        .to_string()
        .contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
    fs::remove_dir_all(root).unwrap();
}

/// Both admin "Check for updates" handlers must use the admin freshness window:
/// a release observation cached 90 s ago (inside the 15-minute background window)
/// is re-queried, so a release published since then is reported immediately.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_check_update_handlers_requery_upstream_past_the_admin_window() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let name = "routes::update_error_regressions::admin_check_update_handlers_requery_upstream_past_the_admin_window";
    if env::var("AF_UPDATE_ERROR_CHILD").as_deref() != Ok(name) {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("AF_UPDATE_ERROR_CHILD", name)
            .status()
            .unwrap()
            .success());
        return;
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = hits.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            server_hits.fetch_add(1, Ordering::SeqCst);
            let mut request = vec![0u8; 4096];
            let _ = socket.read(&mut request).await;
            let body = r#"[{"tag_name":"v1.1.0","html_url":"https://github.com/fixture-owner/fixture/releases/tag/v1.1.0"}]"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });

    let root = env::temp_dir().join(format!("uc-{}", &uuid::Uuid::new_v4().to_string()[..8]));
    fs::create_dir_all(root.join("install")).unwrap();
    fs::create_dir_all(root.join("opt/fixture")).unwrap();
    for key in [
        "AETHERFLOW_FS_ROOT",
        "AETHERFLOW_CONFIG_ROOT",
        "AETHERFLOW_RELEASE_ROOT",
    ] {
        env::set_var(key, &root);
    }
    let db = root.join("fixture.sqlite");
    for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
        env::set_var(key, &db);
    }
    env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    env::set_var("AETHERFLOW_SKIP_ENV_FILES", "1");
    env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &origin);
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", root.join("packages.json"));
    env::set_var(
        "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
        root.join("automation.json"),
    );
    fs::write(root.join("install/.fixture.lock"), "installed").unwrap();
    fs::write(root.join("opt/fixture/.af-version"), "1.0.0\n").unwrap();
    let binary = root.join("opt/fixture/fixture");
    fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        root.join("packages.json"),
        r#"[{"name":"fixture","label":"Fixture","description":"isolated fixture","category":"test","lock_file":"/install/.fixture.lock"}]"#,
    )
    .unwrap();
    fs::write(
        root.join("automation.json"),
        r#"{"fixture":{"update_source":"github","update_repo":"fixture-owner/fixture","version_command":["cat","/opt/fixture/.af-version"]}}"#,
    )
    .unwrap();
    af_db::init_db().unwrap();
    af_services::initialize_package_jobs(rusqlite::Connection::open(&db).unwrap()).unwrap();

    // A pre-release observation of 1.0.0, 90 s old: fresh for background checks, stale for admins.
    let observed = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(90))
        .unwrap_or_else(std::time::Instant::now);
    let seed = |cached_at| {
        af_services::workers::github_release_cache().insert(
            af_services::workers::github_release_cache_key_for_channel(
                &origin,
                "fixture-owner/fixture",
                "stable",
            ),
            (
                "1.0.0".to_string(),
                "https://github.com/fixture-owner/fixture/releases/tag/v1.0.0".to_string(),
                cached_at,
                "2026-01-01T00:00:00Z".to_string(),
            ),
        );
    };

    seed(observed);
    let single = check_single_package_update(Path("fixture".to_string())).await;
    assert_eq!(single.status(), StatusCode::OK);
    let single: serde_json::Value =
        serde_json::from_slice(&to_bytes(single.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(single["latest_version"], "1.1.0", "{single}");
    assert_eq!(single["update_available"], true, "{single}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    seed(observed);
    let all = check_package_updates().await;
    assert_eq!(all.status(), StatusCode::OK);
    let all: serde_json::Value =
        serde_json::from_slice(&to_bytes(all.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(all["updates_available"], 1, "{all}");
    assert_eq!(all["updates"][0]["latest_version"], "1.1.0", "{all}");
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server.abort();
    fs::remove_dir_all(root).unwrap();
}
