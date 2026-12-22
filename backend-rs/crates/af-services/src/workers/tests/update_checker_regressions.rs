use super::*;
use crate::inventory_regressions::{isolated, Fixture};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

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
