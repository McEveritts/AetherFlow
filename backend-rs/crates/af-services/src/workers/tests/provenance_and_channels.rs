use super::*;

#[tokio::test]
async fn test_detect_installed_version_fails_closed_when_live_cmd_fails_with_af_version() {
    let _env_guard = TEST_ENV_MUTEX.lock().await;
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-fail-closed-{}", uuid::Uuid::new_v4()));
    let opt_dir = temp_dir.join("opt/test-fail-pkg");
    std::fs::create_dir_all(&opt_dir).unwrap();
    std::fs::write(opt_dir.join(".af-version"), "1.0.0").unwrap();

    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let pkg = Package {
        name: "test-fail-pkg".into(),
        // A live command that is guaranteed to fail
        version_command: vec!["/bin/false".into()],
        ..Default::default()
    };

    // Even though .af-version exists with "1.0.0", the configured live probe failed,
    // so detect_installed_version MUST fail closed (Err)
    let res = detect_installed_version(&pkg).await;
    assert!(
        res.is_err(),
        "Expected detect_installed_version to fail closed when live cmd fails"
    );

    let rec = build_package_update_record(
        "test-fail-pkg",
        true,
        res,
        Ok(("1.0.0".to_string(), "https://example.com".to_string())),
        None,
        "2026-11-08T12:00:00Z".to_string(),
    );
    assert_eq!(rec.error, "Installed version could not be confirmed");

    std::env::remove_var("AETHERFLOW_FS_ROOT");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_source_provenance_validation_invalidates_prev_on_mismatch_or_legacy() {
    let origin_a = "https://api.github.com";
    let origin_b = "https://internal-ghe.example.com";
    let repo_a = "owner/repo-a";
    let repo_b = "owner/repo-b";

    let matching_prev = PackageUpdateRecord {
        package_id: "testpkg".to_string(),
        installed: true,
        installed_version: "1.0.0".to_string(),
        latest_version: "1.1.0".to_string(),
        update_available: true,
        checked_at: "2026-11-01T00:00:00Z".to_string(),
        release_url: "https://github.com/owner/repo-a/releases/tag/v1.1.0".to_string(),
        error: String::new(),
        source_key: format!("github:{}|{}", normalize_api_origin(origin_a), repo_a),
    };

    // 1. Matching provenance: previous version, URL, checked_at, and update_available are preserved on error
    let expected_key_a = format!("github:{}|{}", normalize_api_origin(origin_a), repo_a);
    let rec_matching = build_package_update_record_for_source(
        origin_a,
        "github",
        "testpkg",
        true,
        Ok("1.0.0".to_string()),
        Err(anyhow::anyhow!("network unreachable")),
        Some(&matching_prev),
        "2026-11-08T12:00:00Z".to_string(),
        &expected_key_a,
    );
    assert_eq!(rec_matching.latest_version, "1.1.0");
    assert_eq!(
        rec_matching.release_url,
        "https://github.com/owner/repo-a/releases/tag/v1.1.0"
    );
    assert_eq!(rec_matching.checked_at, "2026-11-01T00:00:00Z");
    assert!(rec_matching.update_available);

    // 2. Mismatched origin (origin changed from origin_a to origin_b):
    // prev record must be INVALIDATED (treated as None for latest_version/release_url/checked_at/update_available)
    let expected_key_b_origin = format!("github:{}|{}", normalize_api_origin(origin_b), repo_a);
    let rec_mismatched_origin = build_package_update_record_for_source(
        origin_b,
        "github",
        "testpkg",
        true,
        Ok("1.0.0".to_string()),
        Err(anyhow::anyhow!("network unreachable")),
        Some(&matching_prev),
        "2026-11-08T12:00:00Z".to_string(),
        &expected_key_b_origin,
    );
    assert_eq!(rec_mismatched_origin.latest_version, "");
    assert_eq!(rec_mismatched_origin.release_url, "");
    assert_eq!(rec_mismatched_origin.checked_at, "");
    assert!(!rec_mismatched_origin.update_available);

    // 3. Mismatched repo (repo changed from repo_a to repo_b):
    let expected_key_b_repo = format!("github:{}|{}", normalize_api_origin(origin_a), repo_b);
    let rec_mismatched_repo = build_package_update_record_for_source(
        origin_a,
        "github",
        "testpkg",
        true,
        Ok("1.0.0".to_string()),
        Err(anyhow::anyhow!("network unreachable")),
        Some(&matching_prev),
        "2026-11-08T12:00:00Z".to_string(),
        &expected_key_b_repo,
    );
    assert_eq!(rec_mismatched_repo.latest_version, "");
    assert_eq!(rec_mismatched_repo.release_url, "");
    assert_eq!(rec_mismatched_repo.checked_at, "");
    assert!(!rec_mismatched_repo.update_available);

    // 4. Legacy record without source_key (source_key is empty):
    let legacy_prev = PackageUpdateRecord {
        package_id: "testpkg".to_string(),
        installed: true,
        installed_version: "1.0.0".to_string(),
        latest_version: "1.1.0".to_string(),
        update_available: true,
        checked_at: "2026-11-01T00:00:00Z".to_string(),
        release_url: "https://github.com/owner/repo-a/releases/tag/v1.1.0".to_string(),
        error: String::new(),
        source_key: String::new(), // legacy empty
    };
    let rec_legacy = build_package_update_record_for_source(
        origin_a,
        "github",
        "testpkg",
        true,
        Ok("1.0.0".to_string()),
        Err(anyhow::anyhow!("network unreachable")),
        Some(&legacy_prev),
        "2026-11-08T12:00:00Z".to_string(),
        &expected_key_a,
    );
    assert_eq!(rec_legacy.latest_version, "");
    assert_eq!(rec_legacy.release_url, "");
    assert_eq!(rec_legacy.checked_at, "");
    assert!(!rec_legacy.update_available);
}

#[tokio::test]
async fn test_origin_scoped_rate_limit_cooldowns_isolated() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    clear_github_rate_limits();

    // Start mock origin A: always returns 429 Too Many Requests
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let req_count_a = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let req_count_a_server = req_count_a.clone();
    let server_a = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener_a.accept().await {
            req_count_a_server.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = vec![0; 2048];
            let _ = socket.read(&mut buf).await;
            let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nx-ratelimit-resource: core\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    // Start mock origin B: returns 200 OK with release JSON
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    let server_b = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener_b.accept().await {
            let mut buf = vec![0; 2048];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"tag_name":"v2.0.0","html_url":"http://mock-b/release"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let origin_a = format!("http://{addr_a}");
    let origin_b = format!("http://{addr_b}");

    // First call to origin A gets 429 with x-ratelimit-resource: core and records rate limit cooldown
    let res_a = detect_latest_github_release(&client, &origin_a, "owner/repo").await;
    assert!(res_a.is_err());
    assert!(res_a.unwrap_err().to_string().contains("rate limit"));
    assert_eq!(req_count_a.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Subsequent release discovery request to origin A checking "releases" must be suppressed
    // WITHOUT hitting the server, because "core" cooldown is active and shared across buckets!
    let res_a2 = detect_latest_github_release(&client, &origin_a, "owner/repo").await;
    assert!(res_a2.is_err());
    assert!(res_a2
        .unwrap_err()
        .to_string()
        .contains("rate limit backoff active"));
    assert_eq!(req_count_a.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Cooldown checks across origin A buckets
    assert!(is_github_api_rate_limited(&origin_a, "core"));
    assert!(is_github_api_rate_limited(&origin_a, "releases"));
    assert!(is_github_rate_limited_for_origin(&origin_a, "releases"));
    assert!(github_rate_limit_remaining_secs_for_origin(&origin_a, "releases") > 0);

    // Origin B must be COMPLETELY UNAFFECTED!
    assert!(!is_github_api_rate_limited(&origin_b, "core"));
    assert!(!is_github_api_rate_limited(&origin_b, "releases"));
    assert!(!is_github_api_rate_limited(&origin_b, "default"));

    let res_b = detect_latest_github_release(&client, &origin_b, "owner/repo").await;
    assert!(
        res_b.is_ok(),
        "Origin B request must succeed despite Origin A rate limit: {:?}",
        res_b
    );
    let (ver_b, url_b, _) = res_b.unwrap();
    assert_eq!(ver_b, "2.0.0");
    assert_eq!(url_b, "http://mock-b/release");

    server_a.abort();
    server_b.abort();
    clear_github_rate_limits();
}

#[tokio::test]
async fn test_git_tag_channel_filtering_and_prerelease_rules() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-git-channel-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();

    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&temp_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(temp_dir.join("README.md"), "hello").unwrap();
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "initial commit"]);

    // Create tags:
    // v0.9.0 (stable)
    // v1.0.0-0.1 (numeric prerelease)
    // v1.0.0-nightly (arbitrary prerelease)
    run_git(&["tag", "v0.9.0"]);
    run_git(&["tag", "v1.0.0-0.1"]);
    run_git(&["tag", "v1.0.0-nightly"]);

    let repo_url = temp_dir.to_str().unwrap();

    // 1. On "stable" (or ""), numeric prerelease v1.0.0-0.1 and v1.0.0-nightly are ignored -> selects 0.9.0!
    let res_stable = detect_latest_git_tag_for_channel(repo_url, "", "stable").await;
    assert!(
        res_stable.is_ok(),
        "Expected stable tag: {:?}",
        res_stable.err()
    );
    assert_eq!(res_stable.unwrap().0, "0.9.0");

    let res_default = detect_latest_git_tag_for_channel(repo_url, "", "").await;
    assert!(res_default.is_ok());
    assert_eq!(res_default.unwrap().0, "0.9.0");

    // 2. On "prerelease" or "nightly" channel, prereleases are allowed -> selects 1.0.0-nightly
    let res_nightly = detect_latest_git_tag_for_channel(repo_url, "", "nightly").await;
    assert!(res_nightly.is_ok());
    assert_eq!(res_nightly.unwrap().0, "1.0.0-nightly");

    // 3. Repository with ONLY prereleases:
    // Delete v0.9.0
    run_git(&["tag", "-d", "v0.9.0"]);
    run_git(&["tag", "v1.0.0-rc.1"]);

    // On "stable", no stable candidate exists -> MUST RETURN Err (never fall back to prerelease!)
    let res_no_stable = detect_latest_git_tag_for_channel(repo_url, "", "stable").await;
    assert!(
        res_no_stable.is_err(),
        "Expected Err when only prerelease tags exist on stable channel"
    );
    let err_msg = res_no_stable.unwrap_err().to_string();
    assert!(
        err_msg.contains("No stable release tags found"),
        "actual error: {err_msg}"
    );

    // On "rc" or "beta", selects v1.0.0-rc.1
    let res_rc = detect_latest_git_tag_for_channel(repo_url, "", "rc").await;
    assert!(res_rc.is_ok());
    assert_eq!(res_rc.unwrap().0, "1.0.0-rc.1");

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_rate_limit_body_only_403_activates_cooldown() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    clear_github_rate_limits();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let req_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let req_count_srv = req_count.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            req_count_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = vec![0; 2048];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"message": "API rate limit exceeded for 203.0.113.1."}"#;
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let origin = format!("http://{addr}");
    let repo = "owner/rate-limited-repo";

    // First call receives 403 with rate limit body and NO rate-limit headers
    let res1 = detect_latest_github_release(&client, &origin, repo).await;
    assert!(res1.is_err());
    let err1 = res1.unwrap_err().to_string();
    assert!(
        err1.contains("rate limit"),
        "expected rate limit error, got: {err1}"
    );
    assert_eq!(req_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Cooldown must be recorded across both "releases" and "core"/"default"
    assert!(is_github_rate_limited_for_origin(&origin, "releases"));
    assert!(is_github_api_rate_limited(&origin, "core"));
    assert!(is_github_api_rate_limited(&origin, "default"));

    // Second consecutive release discovery request must be SUPPRESSED without hitting the mock server
    let res2 = detect_latest_github_release(&client, &origin, repo).await;
    assert!(res2.is_err());
    let err2 = res2.unwrap_err().to_string();
    assert!(
        err2.contains("rate limit backoff active"),
        "expected backoff error, got: {err2}"
    );
    assert_eq!(
        req_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "Second request must be suppressed and not hit the server!"
    );

    server.abort();
    clear_github_rate_limits();
}

#[test]
fn test_explicit_trusted_origin_policy_for_custom_github_enterprise() {
    // 1. Configured GHE origin matches request URL
    assert!(should_attach_github_token(
        "https://ghe.internal.example/api/v3/repos/rclone/rclone/releases/latest",
        "https://ghe.internal.example/api/v3"
    ));

    // 2. Reject untrusted third-party registries even if configured as base
    assert!(!should_attach_github_token(
        "https://pypi.org/pypi/foo/json",
        "https://ghe.internal.example/api/v3"
    ));
    assert!(!should_attach_github_token(
        "https://pypi.org/pypi/foo/json",
        "https://pypi.org"
    ));
    assert!(!should_attach_github_token(
        "https://crates.io/api/v1/crates/foo",
        "https://crates.io"
    ));

    // 3. Reject plain http:// on non-loopback hosts
    assert!(!should_attach_github_token(
        "http://ghe.internal.example/api/v3/repos/a/b",
        "http://ghe.internal.example/api/v3"
    ));

    // 4. Loopback http is permitted
    assert!(should_attach_github_token(
        "http://127.0.0.1:8080/api/v3/repos/a/b",
        "http://127.0.0.1:8080"
    ));
    assert!(should_attach_github_token(
        "http://localhost:9090/repos/a/b",
        "http://localhost:9090"
    ));

    // 5. AF_TRUSTED_GITHUB_ORIGINS environment variable
    std::env::set_var(
        "AF_TRUSTED_GITHUB_ORIGINS",
        "https://extra-ghe.corp.local, https://custom.github.net",
    );
    assert!(should_attach_github_token(
        "https://extra-ghe.corp.local/api/v3/repos/a/b",
        "https://api.github.com"
    ));
    assert!(should_attach_github_token(
        "https://custom.github.net/repos/a/b",
        "https://api.github.com"
    ));
    assert!(!should_attach_github_token(
        "https://untrusted.corp.local/api/v3/repos/a/b",
        "https://api.github.com"
    ));
    std::env::remove_var("AF_TRUSTED_GITHUB_ORIGINS");
}
