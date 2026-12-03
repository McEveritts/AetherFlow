use super::*;
use crate::inventory_regressions::{isolated, Fixture};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[tokio::test]
async fn duplicati_underscore_channel_dated_tags_resolve_on_stable_and_filter_prereleases() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Unit-level classification checks (generic underscore-channel-dated rule)
    assert!(tag_allowed_by_channel_for_source(
        "v2.4.1.2_stable_2026-11-30",
        "stable",
        "github"
    ));
    assert!(!is_prerelease_version_for_channel(
        "v2.4.1.2_stable_2026-11-30"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.4.1.104_canary_2026-11-28",
        "stable",
        "github"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.3.1.1_beta_2026-08-26",
        "stable",
        "github"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.1.0.100_experimental_2024-05-07",
        "stable",
        "github"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.4.1.2-rc1_stable_2026-11-30",
        "stable",
        "github"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.4.1.2_stable_2026-11-30-rc1",
        "stable",
        "github"
    ));
    assert!(tag_allowed_by_channel_for_source(
        "v2.3.1.1_beta_2026-08-26",
        "beta",
        "github"
    ));
    assert!(!tag_allowed_by_channel_for_source(
        "v2.4.1.104_canary_2026-11-28",
        "beta",
        "github"
    ));
    assert!(tag_allowed_by_channel_for_source(
        "v2.4.1.104_canary_2026-11-28",
        "canary",
        "github"
    ));

    // End-to-end discovery against realistic Duplicati releases fixture
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf).await.unwrap();
        let body = serde_json::json!([
            {
                "tag_name": "v2.4.1.104_canary_2026-11-28",
                "html_url": "https://github.com/duplicati/duplicati/releases/tag/v2.4.1.104_canary_2026-11-28",
                "prerelease": true,
                "draft": false,
                "created_at": "2026-11-28T12:57:56Z",
                "published_at": "2026-11-28T12:57:56Z"
            },
            {
                "tag_name": "v2.4.1.2_stable_2026-11-30",
                "html_url": "https://github.com/duplicati/duplicati/releases/tag/v2.4.1.2_stable_2026-11-30",
                "prerelease": false,
                "draft": false,
                "created_at": "2026-11-30T19:14:04Z",
                "published_at": "2026-11-30T19:14:04Z"
            },
            {
                "tag_name": "v2.4.1.1_stable_2026-11-25",
                "html_url": "https://github.com/duplicati/duplicati/releases/tag/v2.4.1.1_stable_2026-11-25",
                "prerelease": false,
                "draft": false,
                "created_at": "2026-11-25T16:32:57Z",
                "published_at": "2026-11-25T16:32:57Z"
            },
            {
                "tag_name": "v2.3.1.1_beta_2026-08-26",
                "html_url": "https://github.com/duplicati/duplicati/releases/tag/v2.3.1.1_beta_2026-08-26",
                "prerelease": true,
                "draft": false,
                "created_at": "2026-08-26T10:40:41Z",
                "published_at": "2026-08-26T10:40:41Z"
            },
            {
                "tag_name": "v2.4.9.9_experimental_2026-12-01",
                "html_url": "https://github.com/duplicati/duplicati/releases/tag/v2.4.9.9_experimental_2026-12-01",
                "prerelease": false,
                "draft": false,
                "created_at": "2026-12-01T10:00:00Z",
                "published_at": "2026-12-01T10:00:00Z"
            }
        ])
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(resp.as_bytes()).await.unwrap();
    });

    let (version, url, _) = detect_latest_github_release_for_channel(
        &build_github_http_client(),
        &origin,
        "duplicati/duplicati",
        "stable",
    )
    .await
    .expect("Duplicati stable channel discovery must succeed");
    assert_eq!(version, "2.4.1.2");
    assert!(url.ends_with("/v2.4.1.2_stable_2026-11-30"));
    assert!(is_remote_version_newer("2.4.1.1", &version));
    assert!(!is_remote_version_newer("2.4.1.2", &version));
    server.await.unwrap();
}

#[tokio::test]
async fn mixed_prefix_multi_page_repo_stops_early_and_uses_etag_conditional_requests() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let request_count = Arc::new(AtomicUsize::new(0));
    let conditional_304_count = Arc::new(AtomicUsize::new(0));
    let req_counter = request_count.clone();
    let c304_counter = conditional_304_count.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            req_counter.fetch_add(1, Ordering::SeqCst);

            let has_matching_etag = req.lines().any(|line| {
                line.to_ascii_lowercase().starts_with("if-none-match:")
                    && line.contains("W/\"outline-p1\"")
            });

            let next_link = format!(
                "<http://{addr}/repositories/125116575/releases?per_page=100&page=2>; rel=\"next\", <http://{addr}/repositories/125116575/releases?per_page=100&page=12>; rel=\"last\""
            );

            if has_matching_etag {
                c304_counter.fetch_add(1, Ordering::SeqCst);
                let resp = format!(
                    "HTTP/1.1 304 Not Modified\r\nETag: W/\"outline-p1\"\r\nLink: {next_link}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                continue;
            }

            // Build a full 100-item page mixing server-v* and manager-v* releases
            // spanning > 1 year in descending created_at order, advertising 12 pages total.
            let mut items = Vec::with_capacity(GITHUB_RELEASE_PAGE_SIZE);
            items.push(serde_json::json!({
                "tag_name": "server-v1.13.0-rc2",
                "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/server-v1.13.0-rc2",
                "prerelease": true,
                "draft": false,
                "created_at": "2026-11-19T15:59:34Z"
            }));
            items.push(serde_json::json!({
                "tag_name": "server-v1.12.3",
                "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/server-v1.12.3",
                "prerelease": false,
                "draft": false,
                "created_at": "2025-02-24T23:07:13Z"
            }));
            items.push(serde_json::json!({
                "tag_name": "server-v1.12.2",
                "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/server-v1.12.2",
                "prerelease": false,
                "draft": false,
                "created_at": "2025-02-21T22:00:59Z"
            }));
            items.push(serde_json::json!({
                "tag_name": "manager-v1.14.0",
                "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/manager-v1.14.0",
                "prerelease": false,
                "draft": false,
                "created_at": "2024-11-14T20:42:06Z"
            }));
            let base_ts = chrono::DateTime::parse_from_rfc3339("2024-11-01T00:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc);
            for i in 4..GITHUB_RELEASE_PAGE_SIZE {
                let ts = (base_ts - chrono::Duration::days(i as i64 * 10)).to_rfc3339();
                items.push(serde_json::json!({
                    "tag_name": format!("server-2020-08-{:02}", (i % 28) + 1),
                    "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/old",
                    "prerelease": true,
                    "draft": false,
                    "created_at": ts
                }));
            }
            let body = serde_json::Value::Array(items).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"outline-p1\"\r\nLink: {next_link}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_github_http_client();
    let origin = format!("http://{addr}");
    let repo = "OutlineFoundation/outline-server";

    // 1. First fetch resolves 1.12.3 on page 1 without fetching pages 2..12.
    let (ver1, url1, _) =
        detect_latest_github_release_for_channel(&client, &origin, repo, "stable")
            .await
            .expect("Outline mixed-prefix discovery must succeed without hitting page cap");
    assert_eq!(ver1, "1.12.3");
    assert!(url1.ends_with("/server-v1.12.3"));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "must stop early after page 1 instead of paging through all 10+ pages"
    );

    // 2. Expire the 15-minute release cache so the next 6h sweep hits the network with If-None-Match.
    let cache_key = github_release_cache_key_for_channel(&origin, repo, "stable");
    github_release_cache().remove(&cache_key);

    let (ver2, url2, _) =
        detect_latest_github_release_for_channel(&client, &origin, repo, "stable")
            .await
            .expect("Conditional 304 response must reuse cached page cleanly");
    assert_eq!(ver2, "1.12.3");
    assert!(url2.ends_with("/server-v1.12.3"));
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        conditional_304_count.load(Ordering::SeqCst),
        1,
        "second fetch must send If-None-Match and receive 304 Not Modified"
    );

    server.abort();
}

#[tokio::test]
async fn mixed_prefix_repo_still_fails_closed_when_ten_pages_have_no_matching_prefix() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await.unwrap_or(0);
            let base_ts = chrono::DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc);
            let items: Vec<_> = (0..GITHUB_RELEASE_PAGE_SIZE)
                .map(|i| {
                    serde_json::json!({
                        "tag_name": format!("manager-v1.{i}.0"),
                        "html_url": "https://github.com/OutlineFoundation/outline-server/releases/tag/manager",
                        "prerelease": false,
                        "draft": false,
                        "created_at": (base_ts - chrono::Duration::days(i as i64)).to_rfc3339()
                    })
                })
                .collect();
            let body = serde_json::Value::Array(items).to_string();
            let next_link = format!(
                "<http://{addr}/repos/OutlineFoundation/outline-server/releases?per_page=100&page=99>; rel=\"next\""
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nLink: {next_link}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let origin = format!("http://{addr}");
    let err = detect_latest_github_release_for_channel(
        &build_github_http_client(),
        &origin,
        "OutlineFoundation/outline-server",
        "stable",
    )
    .await
    .expect_err("must still fail closed when 10 pages contain no eligible server-v* release");
    assert!(
        err.to_string()
            .contains("GitHub release pagination exceeded maximum page limit (10)"),
        "unexpected error: {err}"
    );
    server.abort();
}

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
