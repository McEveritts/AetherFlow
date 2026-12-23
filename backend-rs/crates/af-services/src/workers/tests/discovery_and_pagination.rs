use super::*;

#[tokio::test]
async fn test_runtime_evidence_rejects_non_runtime_and_receipt_rejects_symlink_fifo() {
    let _env_guard = TEST_ENV_MUTEX.lock().await;
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-runtime-evidence-{}", uuid::Uuid::new_v4()));
    let opt_dir = temp_dir.join("opt/evidence-pkg");
    std::fs::create_dir_all(&opt_dir).unwrap();

    let version_file = opt_dir.join(".af-version");
    std::fs::write(&version_file, "1.2.3").unwrap();
    std::fs::write(opt_dir.join("install.log"), "Installation finished").unwrap();
    std::fs::write(opt_dir.join("anything.lock"), "lock data").unwrap();

    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let pkg = Package {
        name: "evidence-pkg".into(),
        version_command: vec![],
        ..Default::default()
    };

    let res = probe_installed_package_version_strict(&pkg).await;
    assert!(
        res.is_err(),
        "Expected failure without executable runtime files"
    );
    assert!(
        res.unwrap_err()
            .to_string()
            .contains("No independent runtime evidence found"),
        "Should reject non-runtime files as evidence"
    );

    use std::os::unix::fs::PermissionsExt;
    let non_exec_bin = opt_dir.join("non_exec_binary");
    std::fs::write(&non_exec_bin, "#!/bin/sh\necho hi\n").unwrap();
    std::fs::set_permissions(&non_exec_bin, std::fs::Permissions::from_mode(0o644)).unwrap();

    let res2 = probe_installed_package_version_strict(&pkg).await;
    assert!(
        res2.is_err(),
        "Expected failure when binary is not executable (0o644)"
    );

    let symlink_receipt = opt_dir.join("symlink_receipt");
    std::os::unix::fs::symlink(&version_file, &symlink_receipt).unwrap();
    let sym_res = read_receipt_bounded_nofollow(&symlink_receipt);
    assert!(
        sym_res.is_err(),
        "read_receipt_bounded_nofollow must reject symlinks: {:?}",
        sym_res
    );

    let fifo_receipt = opt_dir.join("fifo_receipt");
    let c_fifo = std::ffi::CString::new(fifo_receipt.to_str().unwrap()).unwrap();
    let mkfifo_ret = unsafe { af_release::lifecycle::libc::mkfifo(c_fifo.as_ptr(), 0o644) };
    assert_eq!(mkfifo_ret, 0, "mkfifo failed");
    let fifo_res = read_receipt_bounded_nofollow(&fifo_receipt);
    assert!(
        fifo_res.is_err(),
        "read_receipt_bounded_nofollow must reject FIFOs: {:?}",
        fifo_res
    );

    std::env::remove_var("AETHERFLOW_FS_ROOT");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_github_release_discovery_fails_closed_on_page_2_failure() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = match listener.accept().await {
                Ok(conn) => conn,
                Err(_) => break,
            };
            let mut buf = vec![0; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]);

            let (status, body) = if req_str.contains("page=2") {
                (
                    "HTTP/1.1 500 Internal Server Error",
                    r#"{"message": "Server Error"}"#.to_string(),
                )
            } else {
                let mut items = Vec::new();
                for i in 1..=GITHUB_RELEASE_PAGE_SIZE {
                    items.push(format!(
                        r#"{{"tag_name": "v1.0.{}", "html_url": "https://github.com/org/repo/releases/v1.0.{}", "prerelease": false, "draft": false}}"#,
                        i, i
                    ));
                }
                ("HTTP/1.1 200 OK", format!("[{}]", items.join(",")))
            };

            let resp = format!(
                "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let origin = format!("http://{addr}");
    let repo = "test-owner/fail-page2-repo";

    let res = detect_latest_github_release_for_channel(&client, &origin, repo, "stable").await;
    assert!(
        res.is_err(),
        "Must fail closed when page 2 returns HTTP 500"
    );
    let err_msg = res.unwrap_err().to_string();
    assert!(
        err_msg.contains("GitHub API returned 500") || err_msg.contains("on page 2"),
        "error: {err_msg}"
    );

    let cache_key = github_release_cache_key_for_channel(&origin, repo, "stable");
    let cached = github_release_cache().get(&cache_key).cloned();
    assert!(
        cached.is_none(),
        "Incomplete discovery result must NOT be cached!"
    );

    server.abort();
}

#[test]
fn test_canonical_update_source_key_and_persistence_scrub_secrets() {
    // 1. API base with userinfo and query parameters
    let dirty_api =
        "https://user:super_secret_pass@api.github.internal.com:443/v3?token=secret_query#anchor";
    let pkg_github = Package {
        name: "myapp".into(),
        update_source: "github".into(),
        update_repo: "myorg/myapp".into(),
        update_channel: "stable".into(),
        ..Default::default()
    };

    let key = canonical_update_source_key(dirty_api, &pkg_github);
    assert!(
        !key.contains("super_secret_pass"),
        "Key must not contain password: {key}"
    );
    assert!(
        !key.contains("user:"),
        "Key must not contain userinfo: {key}"
    );
    assert!(
        !key.contains("secret_query"),
        "Key must not contain query parameters: {key}"
    );
    assert_eq!(
        key,
        "github:https://api.github.internal.com/v3|myorg/myapp|stable"
    );

    // 2. Git remote URL with query parameters containing secret tokens
    let dirty_git_url =
        "https://git.example.com/team/App.git?token=secret123&access_token=xyz#frag";
    let pkg_git = Package {
        name: "myapp-git".into(),
        update_source: "git".into(),
        update_repo: "team/App".into(),
        update_repo_url: dirty_git_url.into(),
        update_channel: "stable".into(),
        ..Default::default()
    };

    let git_key = canonical_update_source_key("", &pkg_git);
    assert!(
        !git_key.contains("secret123"),
        "Git source key must not contain token: {git_key}"
    );
    assert!(
        !git_key.contains("access_token"),
        "Git source key must not contain access_token: {git_key}"
    );

    let disp_git = sanitize_git_remote_url_for_display(dirty_git_url);
    assert_eq!(disp_git, "https://git.example.com/team/App.git");
    assert!(!disp_git.contains("secret123"));
    assert!(!disp_git.contains("access_token"));

    // 3. Test persist_package_update_record sanitizes source_key, latest_version, installed_version
    let dirty_record = PackageUpdateRecord {
        package_id: "test-scrub-pkg".into(),
        installed: true,
        installed_version: "1.0.0-token=secret_in_version".into(),
        latest_version: "2.0.0-password=secret_in_latest".into(),
        update_available: true,
        checked_at: "2026-11-09T00:00:00Z".into(),
        release_url: "https://git.example.com/repo.git?secret=leak".into(),
        error: "curl -u admin:super_secret_curl https://example.com".into(),
        source_key: "github:https://api.github.com|myorg/myapp|stable?token=secret_in_key".into(),
    };

    persist_package_update_record(&dirty_record);
    if let Ok(conn) = af_db::get_conn() {
        let mut stmt = conn.prepare("SELECT installed_version, latest_version, update_url, last_error, source_key FROM app_updates WHERE package_name = ?1").unwrap();
        let mut rows = stmt.query(params!["test-scrub-pkg"]).unwrap();
        if let Some(row) = rows.next().unwrap() {
            let saved_inst: String = row.get(0).unwrap();
            let saved_latest: String = row.get(1).unwrap();
            let saved_url: String = row.get(2).unwrap();
            let saved_err: String = row.get(3).unwrap();
            let saved_key: String = row.get(4).unwrap();

            assert!(
                !saved_inst.contains("secret_in_version"),
                "installed_version must redact secrets"
            );
            assert!(
                !saved_latest.contains("secret_in_latest"),
                "latest_version must redact secrets"
            );
            assert!(
                !saved_url.contains("leak"),
                "update_url must redact secrets"
            );
            assert!(
                !saved_err.contains("super_secret_curl"),
                "last_error must redact curl user credentials"
            );
            assert!(
                !saved_key.contains("secret_in_key"),
                "source_key must redact secrets"
            );
        }
    }
}
