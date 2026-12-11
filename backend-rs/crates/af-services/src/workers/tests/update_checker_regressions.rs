use super::*;
use crate::inventory_regressions::{isolated, Fixture};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[tokio::test]
async fn pyload_probe_reads_importlib_metadata_under_sandbox_and_parses_pep440_version() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = TEST_ENV_MUTEX.lock().await;
    let automation: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../config/package_automation.json"
    ))
    .unwrap();
    let pyload_cmd: Vec<String> = automation["pyload"]["version_command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(pyload_cmd[0], "/opt/pyload/.venv/bin/python");
    assert!(pyload_cmd.contains(&"-I".to_string()));
    assert!(pyload_cmd
        .iter()
        .any(|arg| arg.contains("importlib.metadata") && arg.contains("pyload-ng")));

    // Verify PEP 440 version extraction and comparison (no truncation to 0.5.0)
    assert_eq!(extract_version("0.5.0b3.dev102", ""), "0.5.0b3.dev102");
    assert!(is_remote_version_newer("0.5.0b3.dev102", "0.5.0b3.dev103"));
    assert!(!is_remote_version_newer("0.5.0b3.dev102", "0.5.0b3.dev102"));

    // Run the configured pyLoad probe command inside an isolated private root
    // with HOME=/nonexistent enforced by the probe sandbox.
    let temp_dir = std::env::temp_dir().join(format!("af-pyload-probe-{}", uuid::Uuid::new_v4()));
    let venv_bin = temp_dir.join("opt/pyload/.venv/bin");
    std::fs::create_dir_all(&venv_bin).unwrap();
    let python_stub = venv_bin.join("python");
    std::fs::write(
        &python_stub,
        "#!/bin/sh\n\
         test \"$HOME\" = \"/nonexistent\" || exit 91\n\
         test \"$1\" = \"-I\" || exit 92\n\
         test \"$2\" = \"-c\" || exit 93\n\
         printf '0.5.0b3.dev102\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&python_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);
    let pkg = Package {
        name: "pyload".into(),
        update_source: "pypi".into(),
        update_package: "pyload-ng".into(),
        version_command: pyload_cmd,
        ..Default::default()
    };
    let detected = run_live_version_command(&pkg, Duration::from_secs(5))
        .await
        .expect("pyLoad probe must succeed under HOME=/nonexistent sandbox");
    assert_eq!(detected, "0.5.0b3.dev102");

    std::env::remove_var("AETHERFLOW_FS_ROOT");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn servarr_deps_json_probe_resolves_fast_without_dll_scan_and_timeout_budget_covers_feed() {
    let _env_guard = TEST_ENV_MUTEX.lock().await;
    let automation: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../config/package_automation.json"
    ))
    .unwrap();

    let temp_dir = std::env::temp_dir().join(format!("af-arr-deps-probe-{}", uuid::Uuid::new_v4()));
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    for (pkg_name, dir_name, version) in [
        ("sonarr", "Sonarr", "4.0.12.2823"),
        ("radarr", "Radarr", "5.18.4.9674"),
        ("lidarr", "Lidarr", "2.9.6.4552"),
        ("prowlarr", "Prowlarr", "1.30.2.4939"),
        ("readarr", "Readarr", "0.4.18.2805"),
    ] {
        let app_dir = temp_dir.join("opt").join(dir_name);
        std::fs::create_dir_all(&app_dir).unwrap();
        let deps = serde_json::json!({
            "targets": {
                ".NETCoreApp,Version=v8.0/linux-x64": {
                    format!("{dir_name}/1.0.0"): {
                        "runtime": {
                            format!("{dir_name}.dll"): {
                                "assemblyVersion": version,
                                "fileVersion": version
                            }
                        }
                    }
                }
            },
            "libraries": {
                format!("{dir_name}/1.0.0"): { "type": "project" }
            }
        });
        std::fs::write(
            app_dir.join(format!("{dir_name}.deps.json")),
            serde_json::to_vec(&deps).unwrap(),
        )
        .unwrap();

        let cmd: Vec<String> = automation[pkg_name]["version_command"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let pkg = Package {
            name: pkg_name.into(),
            update_source: "github".into(),
            version_command: cmd,
            ..Default::default()
        };
        let started = Instant::now();
        let detected = run_live_version_command(&pkg, Duration::from_secs(5))
            .await
            .unwrap_or_else(|e| panic!("{pkg_name} .deps.json probe failed: {e}"));
        assert_eq!(detected, version, "wrong version for {pkg_name}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{pkg_name} probe should complete well under 1s, took {:?}",
            started.elapsed()
        );
    }

    // Verify placeholder versions in .deps.json are skipped cleanly (returning None for deps reader)
    let placeholder_dir = temp_dir.join("opt/Ombi");
    std::fs::create_dir_all(&placeholder_dir).unwrap();
    std::fs::write(
        placeholder_dir.join("Ombi.deps.json"),
        r#"{"libraries":{"Ombi/1.0.0":{"type":"project"}}}"#,
    )
    .unwrap();
    assert_eq!(
        extract_dotnet_deps_json_version(
            "ombi",
            &[
                "bash".into(),
                "-lc".into(),
                "/opt/Ombi/Ombi.deps.json".into()
            ],
            &resolve_fs_path,
        ),
        None
    );

    std::env::remove_var("AETHERFLOW_FS_ROOT");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn failed_or_rolled_back_installs_without_lock_are_not_probed_by_single_refresh() {
    if !isolated(
        "workers::tests::update_checker_regressions::failed_or_rolled_back_installs_without_lock_are_not_probed_by_single_refresh",
    ) {
        return;
    }
    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    ensure_app_updates_columns();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let server = tokio::spawn(async move {
            while let Ok((_socket, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
            }
        });

        std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", format!("http://{addr}"));
        std::env::set_var(
            "AETHERFLOW_PACKAGES_CONFIG",
            fixture.root.join("packages.json"),
        );
        std::env::set_var(
            "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
            fixture.root.join("automation.json"),
        );
        std::fs::write(
            fixture.root.join("packages.json"),
            serde_json::json!([
                {
                    "name": "adguardhome",
                    "label": "AdGuard Home",
                    "description": "DNS",
                    "lock_file": "/install/.adguardhome.lock",
                    "category": "networking"
                },
                {
                    "name": "outlinevpn",
                    "label": "Outline VPN",
                    "description": "VPN",
                    "lock_file": "/install/.outlinevpn.lock",
                    "category": "networking"
                }
            ])
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            fixture.root.join("automation.json"),
            serde_json::json!({
                "adguardhome": {
                    "update_source": "github",
                    "update_repo": "AdguardTeam/AdGuardHome",
                    "version_command": ["bash", "-lc", "/opt/AdGuardHome/AdGuardHome --version 2>/dev/null"]
                },
                "outlinevpn": {
                    "update_source": "github",
                    "update_repo": "OutlineFoundation/outline-server",
                    "version_command": ["cat", "/opt/outlinevpn/.af-version"]
                }
            })
            .to_string(),
        )
        .unwrap();

        // Neither adguardhome nor outlinevpn has /install/.<pkg>.lock (simulating rolled-back failed installs).
        assert!(
            refresh_package_update_by_id("adguardhome").await.is_none(),
            "failed/uninstalled adguardhome must not be probed"
        );
        assert!(
            refresh_package_update_by_id("outlinevpn").await.is_none(),
            "failed/uninstalled outlinevpn must not be probed"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "uninstalled packages must never trigger upstream GitHub API calls"
        );
        let db_rows: i64 = af_db::get_conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM app_updates", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            db_rows, 0,
            "uninstalled packages must not persist rows into app_updates"
        );

        server.abort();
    });
}

#[test]
fn admin_update_check_bypasses_stale_15m_cache_while_background_reuses_it_and_admin_respects_60s_window(
) {
    if !isolated(
        "workers::tests::update_checker_regressions::admin_update_check_bypasses_stale_15m_cache_while_background_reuses_it_and_admin_respects_60s_window",
    ) {
        return;
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    ensure_app_updates_columns();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));
        let seen_if_none_match: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let hits_srv = hits.clone();
        let inm_srv = seen_if_none_match.clone();

        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                for line in req.lines() {
                    if let Some((name, val)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("if-none-match") {
                            inm_srv.lock().unwrap().push(val.trim().to_string());
                        }
                    }
                }
                let body = r#"[{"tag_name":"v0.1.6","html_url":"https://github.com/McEveritts/McHub/releases/tag/v0.1.6"}]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"etag-016\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &origin);
        std::fs::create_dir_all(fixture.root.join("opt/mchub")).unwrap();
        std::fs::write(fixture.root.join("opt/mchub/.af-version"), "0.1.5\n").unwrap();
        let mchub_bin = fixture.root.join("opt/mchub/mchub");
        std::fs::write(&mchub_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &mchub_bin,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        fixture.install("mchub");
        fixture.write_packages(&[serde_json::json!({
            "name": "mchub",
            "label": "McHub",
            "description": "Community hub",
            "lock_file": "/install/.mchub.lock",
            "category": "media"
        })]);
        std::fs::write(
            &fixture.automation,
            serde_json::json!({
                "mchub": {
                    "update_source": "github",
                    "update_repo": "McEveritts/McHub",
                    "version_command": ["cat", "/opt/mchub/.af-version"]
                }
            })
            .to_string(),
        )
        .unwrap();

        let old_observed_at = "2026-12-11T05:55:00Z".to_string();
        let cache_key =
            github_release_cache_key_for_channel(&origin, "McEveritts/McHub", "stable");
        github_release_cache().insert(
            cache_key.clone(),
            (
                "0.1.5".to_string(),
                "https://github.com/McEveritts/McHub/releases/tag/v0.1.5".to_string(),
                Instant::now(),
                old_observed_at.clone(),
            ),
        );
        let releases_url = format!(
            "{}/repos/McEveritts/McHub/releases?per_page={GITHUB_RELEASE_PAGE_SIZE}",
            origin
        );
        let etag_key = github_etag_cache_key(&origin, "McEveritts/McHub", &releases_url);
        store_github_etag_cache(
            etag_key,
            "\"etag-015\"".to_string(),
            br#"[{"tag_name":"v0.1.5","html_url":"https://github.com/McEveritts/McHub/releases/tag/v0.1.5"}]"#
                .to_vec(),
            None,
        );

        // (b) Default/background path reuses the 3-minute-old cached 0.1.5 with zero upstream requests.
        let bg_record = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_package_update_by_id("mchub"),
        )
        .await
        .expect("installed mchub should produce an update record");
        assert_eq!(bg_record.installed_version, "0.1.5");
        assert_eq!(bg_record.latest_version, "0.1.5");
        assert!(!bg_record.update_available);
        assert_eq!(bg_record.checked_at, old_observed_at);
        assert!(bg_record.error.is_empty());
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "background single refresh must not query upstream within 15m window"
        );

        let bg_all =
            with_simulated_cache_age(Duration::from_secs(180), refresh_all_package_updates())
                .await
                .unwrap();
        assert_eq!(bg_all.len(), 1);
        assert_eq!(bg_all[0].latest_version, "0.1.5");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "background full refresh must not query upstream within 15m window"
        );

        // (a) Admin single-package path bypasses the >60s cache, sends If-None-Match, and discovers v0.1.6.
        let admin_record = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_package_update_by_id_for_admin("mchub"),
        )
        .await
        .expect("admin refresh should return mchub record");
        assert_eq!(admin_record.installed_version, "0.1.5");
        assert_eq!(admin_record.latest_version, "0.1.6");
        assert!(admin_record.update_available);
        assert!(admin_record.error.is_empty());
        assert!(!admin_record.checked_at.is_empty());
        assert_ne!(
            admin_record.checked_at, old_observed_at,
            "fresh admin check must update checked_at"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            seen_if_none_match.lock().unwrap().as_slice(),
            &["\"etag-015\"".to_string()],
            "admin check must still send If-None-Match from the ETag cache"
        );

        // (c) Immediate repeat admin check (<60s old) reuses the freshly cached 0.1.6 with no new request.
        let repeat_single = refresh_package_update_by_id_for_admin("mchub")
            .await
            .unwrap();
        assert_eq!(repeat_single.latest_version, "0.1.6");
        assert!(repeat_single.update_available);
        let repeat_all = refresh_all_package_updates_for_admin().await.unwrap();
        assert_eq!(repeat_all.len(), 1);
        assert_eq!(repeat_all[0].latest_version, "0.1.6");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "admin checks within 60s must reuse the fresh cache entry without hitting upstream"
        );

        // (d) L-01: refresh_all_package_updates_for_admin also bypasses a >60s cached observation.
        github_release_cache().insert(
            cache_key.clone(),
            (
                "0.1.5".to_string(),
                "https://github.com/McEveritts/McHub/releases/tag/v0.1.5".to_string(),
                Instant::now(),
                old_observed_at.clone(),
            ),
        );
        let admin_all = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_all_package_updates_for_admin(),
        )
        .await
        .unwrap();
        assert_eq!(admin_all.len(), 1);
        assert_eq!(admin_all[0].latest_version, "0.1.6");
        assert!(admin_all[0].update_available);
        assert!(admin_all[0].error.is_empty());
        assert_ne!(admin_all[0].checked_at, old_observed_at);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "admin full refresh must bypass cached observations older than 60s"
        );

        github_release_cache().remove(&cache_key);
        clear_github_budget_for_origin(&origin);
        server.abort();
    });
}

#[test]
fn admin_update_check_revalidates_etag_304_and_preserves_rate_limit_backoff_error() {
    if !isolated(
        "workers::tests::update_checker_regressions::admin_update_check_revalidates_etag_304_and_preserves_rate_limit_backoff_error",
    ) {
        return;
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    ensure_app_updates_columns();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();

        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let has_etag = req.lines().any(|line| {
                    line.split_once(':').is_some_and(|(k, v)| {
                        k.eq_ignore_ascii_case("if-none-match") && v.trim() == "\"etag-015\""
                    })
                });
                let resp = if has_etag {
                    "HTTP/1.1 304 Not Modified\r\nETag: \"etag-015\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &origin);
        std::fs::create_dir_all(fixture.root.join("opt/mchub")).unwrap();
        std::fs::write(fixture.root.join("opt/mchub/.af-version"), "0.1.5\n").unwrap();
        let mchub_bin = fixture.root.join("opt/mchub/mchub");
        std::fs::write(&mchub_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &mchub_bin,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        fixture.install("mchub");
        fixture.write_packages(&[serde_json::json!({
            "name": "mchub",
            "label": "McHub",
            "description": "Community hub",
            "lock_file": "/install/.mchub.lock",
            "category": "media"
        })]);
        std::fs::write(
            &fixture.automation,
            serde_json::json!({
                "mchub": {
                    "update_source": "github",
                    "update_repo": "McEveritts/McHub",
                    "version_command": ["cat", "/opt/mchub/.af-version"]
                }
            })
            .to_string(),
        )
        .unwrap();

        let old_observed_at = "2026-12-11T05:55:00Z".to_string();
        let cache_key =
            github_release_cache_key_for_channel(&origin, "McEveritts/McHub", "stable");
        github_release_cache().insert(
            cache_key.clone(),
            (
                "0.1.5".to_string(),
                "https://github.com/McEveritts/McHub/releases/tag/v0.1.5".to_string(),
                Instant::now(),
                old_observed_at.clone(),
            ),
        );
        let releases_url = format!(
            "{}/repos/McEveritts/McHub/releases?per_page={GITHUB_RELEASE_PAGE_SIZE}",
            origin
        );
        let etag_key = github_etag_cache_key(&origin, "McEveritts/McHub", &releases_url);
        store_github_etag_cache(
            etag_key,
            "\"etag-015\"".to_string(),
            br#"[{"tag_name":"v0.1.5","html_url":"https://github.com/McEveritts/McHub/releases/tag/v0.1.5"}]"#
                .to_vec(),
            None,
        );

        // 1. Unchanged repo revalidates via 304 Not Modified and refreshes checked_at.
        let revalidated = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_package_update_by_id_for_admin("mchub"),
        )
        .await
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(revalidated.latest_version, "0.1.5");
        assert!(!revalidated.update_available);
        assert!(revalidated.error.is_empty());
        assert_ne!(revalidated.checked_at, old_observed_at);

        // 2. When the cache is 3 minutes old (within 15m) and rate-limit backoff is active,
        //    the forced refresh is denied and the cached observation is served with no error.
        github_release_cache().insert(
            cache_key.clone(),
            (
                "0.1.5".to_string(),
                "https://github.com/McEveritts/McHub/releases/tag/v0.1.5".to_string(),
                Instant::now(),
                old_observed_at.clone(),
            ),
        );
        record_github_api_rate_limit(&origin, "releases", Duration::from_secs(60));

        let throttled = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_package_update_by_id_for_admin("mchub"),
        )
        .await
        .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "admin forced refresh during active backoff must not hit upstream"
        );
        assert_eq!(throttled.latest_version, "0.1.5");
        assert_eq!(throttled.checked_at, old_observed_at);
        assert!(
            throttled.error.is_empty(),
            "denied forced refresh within 15m window must serve cached value with no error, got {:?}",
            throttled.error
        );

        // 3. When the cached entry is OLDER than 15 minutes during active backoff,
        //    even background would fetch, so it still yields the stale fallback + error.
        let stale_limited = with_simulated_cache_age(
            Duration::from_secs(16 * 60),
            refresh_package_update_by_id_for_admin("mchub"),
        )
        .await
        .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "stale (>15m) check during active backoff must still skip upstream"
        );
        assert_eq!(stale_limited.latest_version, "0.1.5");
        assert_eq!(stale_limited.error, "Latest version could not be confirmed");

        github_release_cache().remove(&cache_key);
        clear_github_rate_limits();
        clear_github_budget_for_origin(&origin);
        server.abort();
    });
}

#[tokio::test]
async fn admin_update_check_applies_60s_freshness_to_listenarr_and_git_head_caches() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // --- 1. Listenarr release cache ---
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();

    let server = tokio::spawn(async move {
        let digest = format!("sha256:{}", "a".repeat(64));
        let body = format!(
            r#"[{{"tag_name":"v0.2.0","html_url":"https://github.com/Listenarrs/Listenarr/releases/tag/v0.2.0","assets":[{{"name":"Listenarr-v0.2.0-linux-x64.zip","browser_download_url":"https://github.com/Listenarrs/Listenarr/releases/download/v0.2.0/Listenarr-v0.2.0-linux-x64.zip","digest":"{digest}"}}]}}]"#
        );
        while let Ok((mut socket, _)) = listener.accept().await {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let old_ts = "2026-12-11T05:55:00Z".to_string();
    let listenarr_key =
        github_release_cache_key_for_channel(&origin, "Listenarrs/Listenarr", "stable");
    github_release_cache().insert(
        listenarr_key.clone(),
        (
            "0.1.0".to_string(),
            "https://github.com/Listenarrs/Listenarr/releases/tag/v0.1.0".to_string(),
            Instant::now(),
            old_ts.clone(),
        ),
    );

    let client = build_github_http_client();
    let (bg_ver, _, bg_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        detect_latest_listenarr_release_for_arch(
            &client,
            &origin,
            "Listenarrs/Listenarr",
            "stable",
            "x86_64",
        ),
    )
    .await
    .unwrap();
    assert_eq!(bg_ver, "0.1.0");
    assert_eq!(bg_ts, old_ts);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let (admin_ver, _, admin_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_listenarr_release_for_arch(
            &client,
            &origin,
            "Listenarrs/Listenarr",
            "stable",
            "x86_64",
        )),
    )
    .await
    .unwrap();
    assert_eq!(admin_ver, "0.2.0");
    assert_ne!(admin_ts, old_ts);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let (cached_admin_ver, _, _) =
        with_admin_update_check(detect_latest_listenarr_release_for_arch(
            &client,
            &origin,
            "Listenarrs/Listenarr",
            "stable",
            "x86_64",
        ))
        .await
        .unwrap();
    assert_eq!(cached_admin_ver, "0.2.0");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "Listenarr admin check within 60s must reuse fresh cache"
    );

    github_release_cache().remove(&listenarr_key);
    clear_github_budget_for_origin(&origin);
    server.abort();

    // --- 2. Git HEAD cache ---
    let temp_dir = std::env::temp_dir().join(format!("af-git-head-cache-{}", uuid::Uuid::new_v4()));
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
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(temp_dir.join("README.md"), "v1\n").unwrap();
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "commit 1"]);
    let sha1 = run_git(&["rev-parse", "HEAD"]);

    let repo_url = temp_dir.to_str().unwrap().to_string();
    let repo_slug = format!("fixture/git-head-{}", uuid::Uuid::new_v4());
    let git_key = git_head_cache_key(&repo_url, &repo_slug);
    let stale_sha = "0".repeat(40);
    git_remote_head_cache().insert(
        git_key.clone(),
        (
            stale_sha.clone(),
            "https://github.com/fixture/repo/commits/HEAD".to_string(),
            Instant::now(),
            old_ts.clone(),
        ),
    );

    // Default path reuses the 3-minute-old cached SHA.
    let (bg_sha, _, bg_git_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        detect_latest_git_head(&repo_url, &repo_slug),
    )
    .await
    .unwrap();
    assert_eq!(bg_sha, stale_sha);
    assert_eq!(bg_git_ts, old_ts);

    // Admin path bypasses the >60s cache and observes commit 1.
    let (admin_sha, _, admin_git_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_git_head(&repo_url, &repo_slug)),
    )
    .await
    .unwrap();
    assert_eq!(admin_sha, sha1);
    assert_ne!(admin_git_ts, old_ts);

    // Add commit 2; immediate repeat admin check (<60s old) must still reuse cached sha1.
    std::fs::write(temp_dir.join("README.md"), "v2\n").unwrap();
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "commit 2"]);
    let sha2 = run_git(&["rev-parse", "HEAD"]);
    assert_ne!(sha1, sha2);

    let (cached_admin_sha, _, _) =
        with_admin_update_check(detect_latest_git_head(&repo_url, &repo_slug))
            .await
            .unwrap();
    assert_eq!(
        cached_admin_sha, sha1,
        "git HEAD admin check within 60s must reuse fresh cache entry"
    );

    git_remote_head_cache().remove(&git_key);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn github_budget_records_rate_limit_headers_from_200_304_and_403_responses() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let reset_epoch = Utc::now().timestamp() + 600;
    let step = Arc::new(AtomicUsize::new(0));
    let step_srv = step.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let current = step_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let resp = match current {
                0 => {
                    let body = r#"[{"tag_name":"v1.0.0","html_url":"https://github.com/org/hdr-test/releases/tag/v1.0.0"}]"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"etag-hdr-1\"\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 48\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
                1 => format!(
                    "HTTP/1.1 304 Not Modified\r\nETag: \"etag-hdr-1\"\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 47\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
                _ => {
                    let body = r#"{"message":"API rate limit exceeded"}"#;
                    format!(
                        "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
            };
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let repo = "org/hdr-test";
    let cache_key = github_release_cache_key_for_channel(&origin, repo, "stable");

    // 1. 200 OK records limit/remaining/reset/resource.
    let (ver, _, _) = detect_latest_github_release_for_channel(&client, &origin, repo, "stable")
        .await
        .unwrap();
    assert_eq!(ver, "1.0.0");
    let snap200 = get_github_rate_limit_snapshot(&origin, "core")
        .expect("200 response must record GitHub rate-limit snapshot");
    assert_eq!(snap200.limit, Some(60));
    assert_eq!(snap200.remaining, Some(48));
    assert!(snap200.reset_at.is_some_and(|r| r > Instant::now()));
    assert_eq!(snap200.resource, "core");

    // 2. 304 Not Modified updates the recorded snapshot.
    let (ver304, _, _) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_github_release_for_channel(
            &client, &origin, repo, "stable",
        )),
    )
    .await
    .unwrap();
    assert_eq!(ver304, "1.0.0");
    let snap304 = get_github_rate_limit_snapshot(&origin, "core")
        .expect("304 response must update GitHub rate-limit snapshot");
    assert_eq!(snap304.limit, Some(60));
    assert_eq!(snap304.remaining, Some(47));

    // 3. 403 Forbidden also records the quota snapshot (remaining == 0).
    let repo2 = "org/hdr-test-403";
    let err = detect_latest_github_release_for_channel(&client, &origin, repo2, "stable")
        .await
        .expect_err("403 rate-limit response must fail");
    assert!(err.to_string().to_ascii_lowercase().contains("rate limit"));
    let snap403 = get_github_rate_limit_snapshot(&origin, "core")
        .expect("403 response must record GitHub rate-limit snapshot");
    assert_eq!(snap403.limit, Some(60));
    assert_eq!(snap403.remaining, Some(0));
    assert!(is_github_quota_exhausted(&origin, "releases"));

    github_release_cache().remove(&cache_key);
    clear_github_rate_limits();
    clear_github_budget_for_origin(&origin);
    server.abort();
}

#[test]
fn github_budget_enforces_reserve_for_admin_forced_refresh() {
    if !isolated(
        "workers::tests::update_checker_regressions::github_budget_enforces_reserve_for_admin_forced_refresh",
    ) {
        return;
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    ensure_app_updates_columns();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let reset_epoch = Utc::now().timestamp() + 600;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();

        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let tag = if n == 0 { "v0.1.5" } else { "v0.1.6" };
                let body = format!(
                    r#"[{{"tag_name":"{tag}","html_url":"https://github.com/McEveritts/McHub/releases/tag/{tag}"}}]"#
                );
                // Reserve for limit=60 is max(10, 60/5) = 12; remaining=12 is at the reserve.
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 12\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &origin);
        std::fs::create_dir_all(fixture.root.join("opt/mchub")).unwrap();
        std::fs::write(fixture.root.join("opt/mchub/.af-version"), "0.1.5\n").unwrap();
        let mchub_bin = fixture.root.join("opt/mchub/mchub");
        std::fs::write(&mchub_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &mchub_bin,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        fixture.install("mchub");
        fixture.write_packages(&[serde_json::json!({
            "name": "mchub",
            "label": "McHub",
            "description": "Community hub",
            "lock_file": "/install/.mchub.lock",
            "category": "media"
        })]);
        std::fs::write(
            &fixture.automation,
            serde_json::json!({
                "mchub": {
                    "update_source": "github",
                    "update_repo": "McEveritts/McHub",
                    "version_command": ["cat", "/opt/mchub/.af-version"]
                }
            })
            .to_string(),
        )
        .unwrap();

        // Cold check populates the cache and learns limit=60, remaining=12.
        let initial = refresh_package_update_by_id("mchub").await.unwrap();
        assert_eq!(initial.latest_version, "0.1.5");
        assert!(initial.error.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Following admin check on the 3-minute-old entry must be denied by reserve:
        // zero upstream calls, cached value + original checked_at, no error.
        let throttled = with_simulated_cache_age(
            Duration::from_secs(180),
            refresh_package_update_by_id_for_admin("mchub"),
        )
        .await
        .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "admin forced refresh at or below reserve must not send an upstream request"
        );
        assert_eq!(throttled.latest_version, "0.1.5");
        assert_eq!(throttled.checked_at, initial.checked_at);
        assert!(throttled.error.is_empty());

        let cache_key =
            github_release_cache_key_for_channel(&origin, "McEveritts/McHub", "stable");
        github_release_cache().remove(&cache_key);
        clear_github_budget_for_origin(&origin);
        server.abort();
    });
}

#[test]
fn github_budget_proactively_skips_requests_when_remaining_is_zero_with_future_reset() {
    if !isolated(
        "workers::tests::update_checker_regressions::github_budget_proactively_skips_requests_when_remaining_is_zero_with_future_reset",
    ) {
        return;
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    ensure_app_updates_columns();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let reset_epoch = Utc::now().timestamp() + 600;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();

        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = r#"[{"tag_name":"v0.1.5","html_url":"https://github.com/McEveritts/McHub/releases/tag/v0.1.5"}]"#;
                // 200 OK (no 403 reactive backoff), but remaining == 0 with a future reset.
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &origin);
        std::fs::create_dir_all(fixture.root.join("opt/mchub")).unwrap();
        std::fs::write(fixture.root.join("opt/mchub/.af-version"), "0.1.5\n").unwrap();
        let mchub_bin = fixture.root.join("opt/mchub/mchub");
        std::fs::write(&mchub_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &mchub_bin,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        fixture.install("mchub");
        fixture.write_packages(&[serde_json::json!({
            "name": "mchub",
            "label": "McHub",
            "description": "Community hub",
            "lock_file": "/install/.mchub.lock",
            "category": "media"
        })]);
        std::fs::write(
            &fixture.automation,
            serde_json::json!({
                "mchub": {
                    "update_source": "github",
                    "update_repo": "McEveritts/McHub",
                    "version_command": ["cat", "/opt/mchub/.af-version"]
                }
            })
            .to_string(),
        )
        .unwrap();

        // First call succeeds with remaining == 0 (reactive backoff is NOT active).
        let initial = refresh_package_update_by_id("mchub").await.unwrap();
        assert_eq!(initial.latest_version, "0.1.5");
        assert!(initial.error.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!is_github_api_rate_limited(&origin, "releases"));
        assert!(is_github_quota_exhausted(&origin, "releases"));

        // Entry ages past 15 minutes; background check must skip the network call
        // and return the stale fallback with "Latest version could not be confirmed".
        let stale = with_simulated_cache_age(
            Duration::from_secs(16 * 60),
            refresh_package_update_by_id("mchub"),
        )
        .await
        .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "background check must skip upstream request when remaining == 0 with future reset"
        );
        assert_eq!(stale.latest_version, "0.1.5");
        assert_eq!(stale.checked_at, initial.checked_at);
        assert_eq!(stale.error, "Latest version could not be confirmed");

        let cache_key =
            github_release_cache_key_for_channel(&origin, "McEveritts/McHub", "stable");
        github_release_cache().remove(&cache_key);
        clear_github_budget_for_origin(&origin);
        server.abort();
    });
}

#[tokio::test]
async fn github_budget_token_bucket_throttles_after_capacity_and_recovers_after_refill() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let reset_epoch = Utc::now().timestamp() + 3600;
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"[{"tag_name":"v2.0.0","html_url":"https://github.com/org/repo/releases/tag/v2.0.0"}]"#;
            // Limit 60 (< 1000), remaining 55 (well above reserve 12), so only the bucket governs.
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-ratelimit-limit: 60\r\nx-ratelimit-remaining: 55\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let old_ts = "2026-12-11T05:55:00Z".to_string();
    let capacity = ADMIN_TOKEN_BUCKET_CAPACITY as usize;
    let total_repos = capacity + 1;
    let mut cache_keys = Vec::with_capacity(total_repos);

    for i in 0..total_repos {
        let repo = format!("org/bucket-repo-{i}");
        let key = github_release_cache_key_for_channel(&origin, &repo, "stable");
        github_release_cache().insert(
            key.clone(),
            (
                "1.0.0".to_string(),
                format!("https://github.com/{repo}/releases/tag/v1.0.0"),
                Instant::now(),
                old_ts.clone(),
            ),
        );
        cache_keys.push((repo, key));
    }

    // Consume the full bucket capacity across distinct repos.
    for (i, (repo, _)) in cache_keys.iter().take(capacity).enumerate() {
        let (ver, _, ts) = with_simulated_cache_age(
            Duration::from_secs(180),
            with_admin_update_check(detect_latest_github_release_for_channel(
                &client, &origin, repo, "stable",
            )),
        )
        .await
        .unwrap();
        assert_eq!(ver, "2.0.0", "forced refresh #{i} should reach upstream");
        assert_ne!(ts, old_ts);
    }
    assert_eq!(hits.load(Ordering::SeqCst), capacity);

    // Next forced refresh must be served from cache without hitting upstream.
    let (overflow_repo, _) = &cache_keys[capacity];
    let (cached_ver, _, cached_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_github_release_for_channel(
            &client,
            &origin,
            overflow_repo,
            "stable",
        )),
    )
    .await
    .unwrap();
    assert_eq!(cached_ver, "1.0.0");
    assert_eq!(cached_ts, old_ts);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        capacity,
        "forced refresh beyond token-bucket capacity must not hit upstream"
    );

    // Partial refill (< 180s for 1 token at 20/hr) stays throttled; >= 180s allows again.
    simulate_github_budget_refill(&origin, Duration::from_secs(120));
    let (still_cached_ver, _, _) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_github_release_for_channel(
            &client,
            &origin,
            overflow_repo,
            "stable",
        )),
    )
    .await
    .unwrap();
    assert_eq!(still_cached_ver, "1.0.0");
    assert_eq!(hits.load(Ordering::SeqCst), capacity);

    simulate_github_budget_refill(&origin, Duration::from_secs(65));
    let (refilled_ver, _, refilled_ts) = with_simulated_cache_age(
        Duration::from_secs(180),
        with_admin_update_check(detect_latest_github_release_for_channel(
            &client,
            &origin,
            overflow_repo,
            "stable",
        )),
    )
    .await
    .unwrap();
    assert_eq!(refilled_ver, "2.0.0");
    assert_ne!(refilled_ts, old_ts);
    assert_eq!(hits.load(Ordering::SeqCst), capacity + 1);

    for (_, key) in cache_keys {
        github_release_cache().remove(&key);
    }
    clear_github_budget_for_origin(&origin);
    server.abort();
}

#[tokio::test]
async fn github_budget_authenticated_limit_bypasses_token_bucket() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let reset_epoch = Utc::now().timestamp() + 3600;
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"[{"tag_name":"v3.0.0","html_url":"https://github.com/org/repo/releases/tag/v3.0.0"}]"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nx-ratelimit-limit: 5000\r\nx-ratelimit-remaining: 4900\r\nx-ratelimit-reset: {reset_epoch}\r\nx-ratelimit-resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let old_ts = "2026-12-11T05:55:00Z".to_string();
    let total_repos = (ADMIN_TOKEN_BUCKET_CAPACITY as usize) + 5;
    let mut cache_keys = Vec::with_capacity(total_repos);

    for i in 0..total_repos {
        let repo = format!("org/auth-repo-{i}");
        let key = github_release_cache_key_for_channel(&origin, &repo, "stable");
        github_release_cache().insert(
            key.clone(),
            (
                "1.0.0".to_string(),
                format!("https://github.com/{repo}/releases/tag/v1.0.0"),
                Instant::now(),
                old_ts.clone(),
            ),
        );
        cache_keys.push((repo, key));
    }

    // All 25 forced refreshes (> bucket capacity 20) succeed because x-ratelimit-limit is 5000.
    for (i, (repo, _)) in cache_keys.iter().enumerate() {
        let (ver, _, ts) = with_simulated_cache_age(
            Duration::from_secs(180),
            with_admin_update_check(detect_latest_github_release_for_channel(
                &client, &origin, repo, "stable",
            )),
        )
        .await
        .unwrap();
        assert_eq!(
            ver, "3.0.0",
            "authenticated forced refresh #{i} must not be throttled by token bucket"
        );
        assert_ne!(ts, old_ts);
    }
    assert_eq!(hits.load(Ordering::SeqCst), total_repos);

    for (_, key) in cache_keys {
        github_release_cache().remove(&key);
    }
    clear_github_budget_for_origin(&origin);
    server.abort();
}
