use super::*;
use crate::routes::marketplace::resolve_dispatch_channel_params;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn send_json_request(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if let Some(tok) = csrf {
        builder = builder.header("X-CSRF-Token", tok);
    }
    let req = if let Some(json_str) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_str.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
    });
    (status, value)
}

#[test]
fn dispatch_channel_params_apply_discovery_overlay_and_switch_rules() {
    let mut nightly_channels = std::collections::BTreeMap::new();
    nightly_channels.insert(
        af_models::UPDATE_CHANNEL_NIGHTLY.to_string(),
        af_models::PackageChannelSpec {
            label: "Nightly (develop branch)".to_string(),
            update_source: "git".to_string(),
            update_repo_url: "https://github.com/fallenbagel/jellyseerr.git".to_string(),
            update_branch: "develop".to_string(),
            version_scheme: "commit".to_string(),
            comparable_with_stable: false,
            ..Default::default()
        },
    );
    let base = af_models::Package {
        name: "jellyseerr".to_string(),
        update_source: "github".to_string(),
        update_repo: "fallenbagel/jellyseerr".to_string(),
        update_channels: nightly_channels,
        ..Default::default()
    };

    // Uninstalled + selected=nightly -> update_channel=nightly, channel_switch=false, overlay applied.
    let mut uninstalled_nightly = base.clone();
    uninstalled_nightly.status = "uninstalled".to_string();
    uninstalled_nightly.selected_channel = "nightly".to_string();
    let (disc, ch, sw) = resolve_dispatch_channel_params(&uninstalled_nightly, "install");
    assert_eq!(ch, "nightly");
    assert!(!sw);
    assert_eq!(disc.update_source, "git");
    assert!(disc.active_channel_spec.is_some());

    // Installed on stable + selected=nightly -> update_channel=nightly, channel_switch=true.
    let mut stable_to_nightly = base.clone();
    stable_to_nightly.status = "installed".to_string();
    stable_to_nightly.installed_channel = "stable".to_string();
    stable_to_nightly.selected_channel = "nightly".to_string();
    let (disc, ch, sw) = resolve_dispatch_channel_params(&stable_to_nightly, "update");
    assert_eq!(ch, "nightly");
    assert!(sw);
    assert_eq!(disc.update_source, "git");

    // Installed on nightly + selected=stable -> update_channel=stable, channel_switch=true, stable discovery.
    let mut nightly_to_stable = base.clone();
    nightly_to_stable.status = "installed".to_string();
    nightly_to_stable.installed_channel = "nightly".to_string();
    nightly_to_stable.selected_channel = "stable".to_string();
    let (disc, ch, sw) = resolve_dispatch_channel_params(&nightly_to_stable, "update");
    assert_eq!(ch, "stable");
    assert!(sw);
    assert_eq!(disc.update_source, "github");
    assert!(disc.active_channel_spec.is_none());

    // Remove never sets channel_switch or nightly channel.
    let (_, ch_rm, sw_rm) = resolve_dispatch_channel_params(&stable_to_nightly, "remove");
    assert!(ch_rm.is_empty());
    assert!(!sw_rm);

    // Reinstall keeps installed=nightly even when selected=stable, with channel_switch=false
    // and consistent nightly discovery overlay.
    let (disc_re_n, ch_re_n, sw_re_n) =
        resolve_dispatch_channel_params(&nightly_to_stable, "reinstall");
    assert_eq!(ch_re_n, "nightly");
    assert!(!sw_re_n);
    assert_eq!(disc_re_n.update_source, "git");
    assert!(disc_re_n.active_channel_spec.is_some());

    // Reinstall keeps installed=stable even when selected=nightly, with channel_switch=false
    // and consistent stable discovery fields.
    let (disc_re_s, ch_re_s, sw_re_s) =
        resolve_dispatch_channel_params(&stable_to_nightly, "reinstall");
    assert_eq!(ch_re_s, "stable");
    assert!(!sw_re_s);
    assert_eq!(disc_re_s.update_source, "github");
    assert!(disc_re_s.active_channel_spec.is_none());

    // Exception: installed=nightly but nightly is no longer declared -> reinstall Stable with channel_switch=true.
    let mut removed_nightly = nightly_to_stable.clone();
    removed_nightly.update_channels.clear();
    let (disc_esc, ch_esc, sw_esc) = resolve_dispatch_channel_params(&removed_nightly, "reinstall");
    assert_eq!(ch_esc, "stable");
    assert!(sw_esc);
    assert_eq!(disc_esc.update_source, "github");
    assert!(disc_esc.active_channel_spec.is_none());

    // Uninstalled reinstall uses selected channel with channel_switch=false.
    let (disc_uninst_re, ch_uninst_re, sw_uninst_re) =
        resolve_dispatch_channel_params(&uninstalled_nightly, "reinstall");
    assert_eq!(ch_uninst_re, "nightly");
    assert!(!sw_uninst_re);
    assert_eq!(disc_uninst_re.update_source, "git");

    // Installed `install` NEVER sets channel_switch=true and keeps installed_channel
    // (both Nightly->Stable and Stable->Nightly, and even if Nightly was withdrawn).
    let (disc_inst_n2s, ch_inst_n2s, sw_inst_n2s) =
        resolve_dispatch_channel_params(&nightly_to_stable, "install");
    assert_eq!(ch_inst_n2s, "nightly");
    assert!(!sw_inst_n2s);
    assert_eq!(disc_inst_n2s.update_source, "git");

    let (disc_inst_s2n, ch_inst_s2n, sw_inst_s2n) =
        resolve_dispatch_channel_params(&stable_to_nightly, "install");
    assert_eq!(ch_inst_s2n, "stable");
    assert!(!sw_inst_s2n);
    assert_eq!(disc_inst_s2n.update_source, "github");

    let (_, ch_inst_removed, sw_inst_removed) =
        resolve_dispatch_channel_params(&removed_nightly, "install");
    assert_eq!(ch_inst_removed, "nightly");
    assert!(!sw_inst_removed);
}

#[tokio::test(flavor = "current_thread")]
async fn channel_endpoint_enforces_auth_csrf_errors_audit_invalidation_and_inventory_redaction() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }

    let (root, _connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    af_services::workers::ensure_app_updates_columns();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", root.join("absent.sock"));
    std::env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    std::env::set_var("AETHERFLOW_HOSTS_FILE", root.join("etc/hosts"));
    std::env::set_var("AETHERFLOW_LAN_IP", "127.0.0.1");
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
    std::fs::create_dir_all(root.join("etc/apache2/sites-available")).unwrap();
    std::fs::create_dir_all(root.join("etc/apache2/sites-enabled")).unwrap();

    // Create a mock GitHub endpoint so on-demand re-check succeeds deterministically without network.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _mock_gh = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = r#"[{"tag_name":"v4.0.15-develop.1","prerelease":true,"draft":false,"html_url":"https://github.com/Sonarr/Sonarr/releases/tag/v4.0.15-develop.1","assets":[{"name":"Sonarr.develop.4.0.15-develop.1.linux-x64.tar.gz","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"name":"Sonarr.develop.4.0.15-develop.1.linux-arm64.tar.gz","digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"name":"Sonarr.develop.4.0.15-develop.1.linux-arm.tar.gz","digest":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}]}]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", format!("http://{addr}"));

    let bin_dir = root.join("usr/local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let sonarr_ver_bin = bin_dir.join("sonarr-ver");
    std::fs::write(&sonarr_ver_bin, "#!/bin/sh\necho 4.0.14\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sonarr_ver_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let catalog = root.join("packages.json");
    let automation = root.join("automation.json");
    std::fs::write(
        &catalog,
        serde_json::to_vec(&serde_json::json!([
            {
                "name": "sonarr",
                "label": "Sonarr",
                "description": "TV PVR",
                "category": "media",
                "lock_file": "/install/.sonarr.lock",
                "service_type": "systemd",
                "service_name": "sonarr",
                "default_port": 8989
            },
            {
                "name": "syncthing",
                "label": "Syncthing",
                "description": "File sync",
                "category": "sync",
                "lock_file": "/install/.syncthing.lock",
                "service_type": "systemd",
                "service_name": "syncthing",
                "default_port": 8384
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &automation,
        serde_json::to_vec(&serde_json::json!({
            "sonarr": {
                "update_source": "github",
                "update_repo": "Sonarr/Sonarr",
                "version_command": ["/usr/local/bin/sonarr-ver"],
                "channels": {
                    "nightly": {
                        "label": "Nightly (develop)",
                        "description": "Pre-release develop builds",
                        "version_scheme": "semver",
                        "comparable_with_stable": true
                    }
                }
            },
            "syncthing": {
                "update_source": "github",
                "update_repo": "syncthing/syncthing"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
    std::fs::create_dir_all(root.join("install")).unwrap();
    std::fs::write(root.join("install/.sonarr.lock"), "installed\n").unwrap();

    // Seed users and a stale app_updates row for sonarr.
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute_batch(
            "INSERT INTO users(id, username, role) VALUES (1, 'admin', 'admin'), (2, 'viewer', 'user');
             INSERT INTO app_updates (package_name, installed_version, latest_version, update_available, update_url, checked_at, last_error, source_key)
             VALUES ('sonarr', '4.0.14', '4.0.14', 0, 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.14', '2026-12-01T00:00:00Z', '', 'github:old|Sonarr/Sonarr|stable');",
        )
        .unwrap();
    }

    let (admin_jwt, _) = crate::auth::create_standard_jwt(1, &HeaderMap::new()).unwrap();
    let (viewer_jwt, _) = crate::auth::create_standard_jwt(2, &HeaderMap::new()).unwrap();
    let csrf = "test-csrf-channel-token";
    let admin_cookie = format!("aetherflow_session={admin_jwt}; csrf_token={csrf}");
    let viewer_cookie = format!("aetherflow_session={viewer_jwt}; csrf_token={csrf}");

    let app = build_router();

    // 1. Unauthenticated -> 401.
    let (st, _) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        None,
        None,
        Some(r#"{"channel":"nightly"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Non-admin viewer -> 403.
    let (st, _) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        Some(&viewer_cookie),
        Some(csrf),
        Some(r#"{"channel":"nightly"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 3. Admin without CSRF header -> 403.
    let (st, _) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        Some(&admin_cookie),
        None,
        Some(r#"{"channel":"nightly"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Unknown package -> 404.
    let (st, _) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/nonexistent/channel",
        Some(&admin_cookie),
        Some(csrf),
        Some(r#"{"channel":"stable"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 5. Unknown channel / empty channel / undeclared nightly -> 400.
    for (pkg, payload) in [
        ("sonarr", r#"{"channel":"beta"}"#),
        ("sonarr", r#"{"channel":""}"#),
        ("sonarr", r#"not-json"#),
        ("syncthing", r#"{"channel":"nightly"}"#),
    ] {
        let (st, body) = send_json_request(
            &app,
            Method::PUT,
            &format!("/api/v1/admin/packages/{pkg}/channel"),
            Some(&admin_cookie),
            Some(csrf),
            Some(payload),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for pkg={pkg} payload={payload}, got {body}"
        );
    }

    // 6. Active lifecycle job -> 409.
    assert!(af_services::try_start_package_job(
        af_services::PackageJobInfo {
            job_id: "active-ch-job".into(),
            package_id: "sonarr".into(),
            action: "update".into(),
            status: "updating".into(),
            progress: 20,
            last_line: "updating".into(),
            started_at: chrono::Utc::now().to_rfc3339(),
            expected_target_version: Some("4.0.15".into()),
        }
    ));
    let (st, _) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        Some(&admin_cookie),
        Some(csrf),
        Some(r#"{"channel":"nightly"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    af_services::finish_package_job("sonarr", "update", true, "", "active-ch-job").unwrap();

    // 7. Valid PUT to nightly -> 200, DB updated, audit written, app_updates invalidated & re-checked.
    let (st, resp) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        Some(&admin_cookie),
        Some(csrf),
        Some(r#"{"channel":"nightly"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "unexpected error: {resp}");
    assert_eq!(resp["package"], "sonarr");
    assert_eq!(resp["selected_channel"], "nightly");
    assert_eq!(resp["installed_channel"], "stable");
    let opts = resp["update_channels"].as_array().unwrap();
    assert_eq!(opts.len(), 2);
    assert_eq!(opts[0]["id"], "stable");
    assert_eq!(opts[1]["id"], "nightly");

    // Verify audit log recorded `package_channel_update`.
    let (audit_entries, _) = af_db::list_audit_entries(20, 0, "", "").unwrap();
    assert!(
        audit_entries
            .iter()
            .any(|e| e.action == "package_channel_update" && e.target_id == "sonarr"),
        "audit log missing package_channel_update: {audit_entries:?}"
    );

    // Verify stale source_key was replaced by invalidation + re-check (no longer `github:old|...`).
    {
        let conn = af_db::get_read_conn().unwrap();
        let sk: String = conn
            .query_row(
                "SELECT source_key FROM app_updates WHERE package_name = 'sonarr'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(sk, "github:old|Sonarr/Sonarr|stable");
    }

    // 8. Unauthenticated marketplace inventory redaction:
    //    `update_channels` IS present for sonarr (empty/omitted for syncthing),
    //    `selected_channel` and `installed_channel` MUST be absent!
    let (st_pub, pub_body) = send_json_request(
        &app,
        Method::GET,
        "/api/v1/public/marketplace",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st_pub, StatusCode::OK);
    let pub_apps = pub_body.as_array().unwrap();
    let pub_sonarr = pub_apps.iter().find(|a| a["id"] == "sonarr").unwrap();
    assert_eq!(pub_sonarr["update_channels"].as_array().unwrap().len(), 2);
    assert!(
        pub_sonarr.get("selected_channel").is_none(),
        "public inventory must redact selected_channel: {pub_sonarr}"
    );
    assert!(
        pub_sonarr.get("installed_channel").is_none(),
        "public inventory must redact installed_channel: {pub_sonarr}"
    );
    let pub_syncthing = pub_apps.iter().find(|a| a["id"] == "syncthing").unwrap();
    assert!(pub_syncthing.get("update_channels").is_none());
    assert!(pub_syncthing.get("selected_channel").is_none());
    assert!(pub_syncthing.get("installed_channel").is_none());

    // 9. Authenticated marketplace inventory includes update_channels, selected_channel, installed_channel.
    let (st_auth, auth_body) = send_json_request(
        &app,
        Method::GET,
        "/api/v1/public/marketplace",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_auth, StatusCode::OK);
    let auth_apps = auth_body.as_array().unwrap();
    let auth_sonarr = auth_apps.iter().find(|a| a["id"] == "sonarr").unwrap();
    assert_eq!(auth_sonarr["update_channels"].as_array().unwrap().len(), 2);
    assert_eq!(auth_sonarr["selected_channel"], "nightly");
    assert_eq!(auth_sonarr["installed_channel"], "stable");

    // 10. Uninstalled app PUT invalidates any stale app_updates row to empty source_key and latest_version.
    std::fs::remove_file(root.join("install/.sonarr.lock")).unwrap();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE app_updates SET source_key = 'stale-key', latest_version = '9.9.9', update_available = 1 WHERE package_name = 'sonarr'",
            [],
        )
        .unwrap();
    }
    let (st2, resp2) = send_json_request(
        &app,
        Method::PUT,
        "/api/v1/admin/packages/sonarr/channel",
        Some(&admin_cookie),
        Some(csrf),
        Some(r#"{"channel":"stable"}"#),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(resp2["selected_channel"], "stable");
    assert_eq!(resp2["installed_channel"], "");
    {
        let conn = af_db::get_read_conn().unwrap();
        let (sk, lv): (String, String) = conn
            .query_row(
                "SELECT source_key, latest_version FROM app_updates WHERE package_name = 'sonarr'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(sk.is_empty(), "expected empty source_key, got {sk}");
        assert!(lv.is_empty(), "expected empty latest_version, got {lv}");
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "current_thread")]
async fn fresh_nightly_install_records_installed_channel_before_refreshing_app_updates() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }

    let (root, _connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    af_services::workers::ensure_app_updates_columns();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", root.join("absent.sock"));
    std::env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    std::env::set_var("AETHERFLOW_HOSTS_FILE", root.join("etc/hosts"));
    std::env::set_var("AETHERFLOW_LAN_IP", "127.0.0.1");
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
    std::fs::create_dir_all(root.join("etc/apache2/sites-available")).unwrap();
    std::fs::create_dir_all(root.join("etc/apache2/sites-enabled")).unwrap();

    let hit_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hit_count_srv = hit_count.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _mock_gh = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let counter = hit_count_srv.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let body = r#"[{"tag_name":"v4.0.15-develop.1","prerelease":true,"draft":false,"html_url":"https://github.com/Sonarr/Sonarr/releases/tag/v4.0.15-develop.1","assets":[{"name":"Sonarr.develop.4.0.15-develop.1.linux-x64.tar.gz","digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"name":"Sonarr.develop.4.0.15-develop.1.linux-arm64.tar.gz","digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"name":"Sonarr.develop.4.0.15-develop.1.linux-arm.tar.gz","digest":"sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}]}]"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", format!("http://{addr}"));

    // Stable probe reports 4.0.14; nightly probe reports 4.0.15-develop.1.
    // If refresh ran BEFORE installed_channel=nightly was recorded, it would probe
    // with stable (4.0.14) against nightly (4.0.15-develop.1) and emit a spurious update notification.
    let bin_dir = root.join("usr/local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let stable_ver_bin = bin_dir.join("sonarr-stable-ver");
    let nightly_ver_bin = bin_dir.join("sonarr-nightly-ver");
    std::fs::write(&stable_ver_bin, "#!/bin/sh\necho 4.0.14\n").unwrap();
    std::fs::write(&nightly_ver_bin, "#!/bin/sh\necho 4.0.15-develop.1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stable_ver_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&nightly_ver_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let catalog = root.join("packages.json");
    let automation = root.join("automation.json");
    std::fs::write(
        &catalog,
        serde_json::to_vec(&serde_json::json!([
            {
                "name": "sonarr",
                "label": "Sonarr",
                "description": "TV PVR",
                "category": "media",
                "lock_file": "/install/.sonarr.lock",
                "service_type": "systemd",
                "service_name": "sonarr",
                "default_port": 8989
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &automation,
        serde_json::to_vec(&serde_json::json!({
            "sonarr": {
                "update_source": "github",
                "update_repo": "Sonarr/Sonarr",
                "version_command": ["/usr/local/bin/sonarr-stable-ver"],
                "channels": {
                    "nightly": {
                        "label": "Nightly (develop)",
                        "description": "Pre-release develop builds",
                        "version_command": ["/usr/local/bin/sonarr-nightly-ver"],
                        "version_scheme": "semver",
                        "comparable_with_stable": true
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
    std::fs::create_dir_all(root.join("install")).unwrap();
    let install_scripts = root.join("packages/package/install");
    std::fs::create_dir_all(&install_scripts).unwrap();
    std::fs::write(
        install_scripts.join("installpackage-sonarr"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();
    let previous_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    // Seed admin user and pre-select nightly before install.
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO users(id, username, role) VALUES (1, 'admin', 'admin')",
            [],
        )
        .unwrap();
    }
    af_db::set_selected_package_channel("sonarr", "nightly", "admin").unwrap();

    let (admin_jwt, _) = crate::auth::create_standard_jwt(1, &HeaderMap::new()).unwrap();
    let csrf = "test-csrf-install-refresh";
    let admin_cookie = format!("aetherflow_session={admin_jwt}; csrf_token={csrf}");
    let app = build_router();

    let (st, resp) = send_json_request(
        &app,
        Method::POST,
        "/api/v1/admin/packages/sonarr/install",
        Some(&admin_cookie),
        Some(csrf),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "install dispatch failed: {resp}");

    // Wait for the spawned lifecycle job to finish.
    let mut completed = false;
    for _ in 0..100 {
        let (_, prog) = send_json_request(
            &app,
            Method::GET,
            "/api/v1/auth/packages/sonarr/progress",
            Some(&admin_cookie),
            None,
            None,
        )
        .await;
        if prog["status"] == "completed" {
            completed = true;
            break;
        }
        assert_ne!(
            prog["status"], "failed",
            "install job failed unexpectedly: {prog}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(completed, "install job did not complete in time");

    let ch_row = af_db::get_package_update_channel("sonarr")
        .unwrap()
        .expect("channel row must exist");
    assert_eq!(ch_row.selected_channel, "nightly");
    assert_eq!(ch_row.installed_channel.as_deref(), Some("nightly"));

    let conn = af_db::get_read_conn().unwrap();
    let (inst_ver, latest_ver, avail): (String, String, i64) = conn
        .query_row(
            "SELECT installed_version, latest_version, update_available FROM app_updates WHERE package_name = 'sonarr'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        inst_ver, "4.0.15-develop.1",
        "refresh must probe with the newly recorded nightly channel"
    );
    assert_eq!(latest_ver, "4.0.15-develop.1");
    assert_eq!(
        avail, 0,
        "fresh nightly install must not report a spurious update_available=true"
    );

    let notif_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        notif_count, 0,
        "fresh nightly install must not emit a spurious update notification"
    );

    let epoch: String = conn
        .query_row(
            "SELECT value FROM system_config WHERE key = 'package_lifecycle_epoch'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        epoch.trim().parse::<u64>().unwrap_or(0) >= 1,
        "package_lifecycle_epoch must be bumped on post-record invalidation: {epoch}"
    );
    assert_eq!(
        hit_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "upstream refresh should run exactly once after recording installed_channel"
    );

    let _ = std::env::set_current_dir(&previous_dir);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "current_thread")]
async fn direct_install_dispatch_refuses_pending_channel_switch_and_preserves_update_and_reinstall_paths(
) {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }

    let (root, _connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    af_services::workers::ensure_app_updates_columns();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", root.join("absent.sock"));
    std::env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    std::env::set_var("AETHERFLOW_HOSTS_FILE", root.join("etc/hosts"));
    std::env::set_var("AETHERFLOW_LAN_IP", "127.0.0.1");
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
    std::fs::create_dir_all(root.join("install")).unwrap();
    std::fs::write(root.join("install/.sonarr.lock"), "installed\n").unwrap();

    let catalog = root.join("packages.json");
    let automation = root.join("automation.json");
    std::fs::write(
        &catalog,
        serde_json::to_vec(&serde_json::json!([
            {
                "name": "sonarr",
                "label": "Sonarr",
                "description": "TV PVR",
                "category": "media",
                "lock_file": "/install/.sonarr.lock",
                "service_type": "systemd",
                "service_name": "sonarr",
                "default_port": 8989
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &automation,
        serde_json::to_vec(&serde_json::json!({
            "sonarr": {
                "update_source": "github",
                "update_repo": "Sonarr/Sonarr",
                "channels": {
                    "nightly": {
                        "label": "Nightly (develop)",
                        "description": "Pre-release develop builds",
                        "version_scheme": "semver",
                        "comparable_with_stable": true
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
    let install_scripts = root.join("packages/package/install");
    std::fs::create_dir_all(&install_scripts).unwrap();
    std::fs::write(
        install_scripts.join("installpackage-sonarr"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();
    let previous_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    let admin = progress_test_user("admin", None);

    // Case A: Installed on Nightly, selector switched to Stable.
    // Direct `install` dispatch MUST be refused with 409 Conflict before starting any job.
    {
        let conn = af_db::get_conn().unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "sonarr", "nightly", "admin")
            .unwrap();
        af_db::set_selected_package_channel_with_conn(&conn, "sonarr", "stable", "admin").unwrap();
    }
    let resp_n2s = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "install",
        "installing",
        false,
        None,
        admin.clone(),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_n2s.status(), StatusCode::CONFLICT);
    let body_n2s = resp_n2s.into_body().collect().await.unwrap().to_bytes();
    let text_n2s = String::from_utf8_lossy(&body_n2s);
    assert!(
        text_n2s.contains("never auto-downgrades")
            && text_n2s.contains("Update")
            && text_n2s.contains("uninstall and install"),
        "unexpected refusal message: {text_n2s}"
    );
    assert!(
        !af_services::package_job_snapshot()
            .unwrap()
            .active
            .contains_key("sonarr"),
        "refused install must not start a lifecycle job"
    );

    // Case B: Installed on Stable, selector switched to Nightly.
    // Direct `install` dispatch MUST also be refused with 409 Conflict.
    {
        let conn = af_db::get_conn().unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "sonarr", "stable", "admin")
            .unwrap();
        af_db::set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
    }
    let resp_s2n = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "install",
        "installing",
        false,
        None,
        admin.clone(),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_s2n.status(), StatusCode::CONFLICT);

    // Case C: `update` with no confirmed app_updates provenance is refused with 409 Conflict.
    let resp_unconfirmed_upd = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "update",
        "updating",
        false,
        None,
        admin.clone(),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_unconfirmed_upd.status(), StatusCode::CONFLICT);

    let _ = std::env::set_current_dir(&previous_dir);
    let _ = std::fs::remove_dir_all(&root);
}

fn channel_dispatch_test_fixture(with_nightly: bool) -> (std::path::PathBuf, std::path::PathBuf) {
    let (root, _connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    af_services::workers::ensure_app_updates_columns();
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &root);
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", root.join("absent.sock"));
    std::env::set_var("AETHERFLOW_DISABLE_HOST_ENV_FILE", "1");
    std::env::set_var("AETHERFLOW_HOSTS_FILE", root.join("etc/hosts"));
    std::env::set_var("AETHERFLOW_LAN_IP", "127.0.0.1");
    // Closed local port: no real network for any post-job refresh.
    std::env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", "http://127.0.0.1:9");
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
    std::fs::create_dir_all(root.join("install")).unwrap();
    std::fs::write(root.join("install/.sonarr.lock"), "installed\n").unwrap();
    let catalog = root.join("packages.json");
    let automation = root.join("automation.json");
    std::fs::write(
        &catalog,
        serde_json::to_vec(&serde_json::json!([{
            "name": "sonarr",
            "label": "Sonarr",
            "description": "TV PVR",
            "category": "media",
            "lock_file": "/install/.sonarr.lock",
            "service_type": "systemd",
            "service_name": "sonarr",
            "default_port": 8989
        }]))
        .unwrap(),
    )
    .unwrap();
    let mut auto = serde_json::json!({
        "sonarr": {
            "update_source": "github",
            "update_repo": "Sonarr/Sonarr"
        }
    });
    if with_nightly {
        auto["sonarr"]["channels"] = serde_json::json!({
            "nightly": {
                "label": "Nightly (develop)",
                "description": "Pre-release develop builds",
                "version_scheme": "semver",
                "comparable_with_stable": true
            }
        });
    }
    std::fs::write(&automation, serde_json::to_vec(&auto).unwrap()).unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
    let install_scripts = root.join("packages/package/install");
    std::fs::create_dir_all(&install_scripts).unwrap();
    std::fs::write(
        install_scripts.join("installpackage-sonarr"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();
    let previous_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    (root, previous_dir)
}

async fn wait_sonarr_job_idle() {
    for _ in 0..200 {
        if !af_services::package_job_snapshot()
            .map(|s| s.active.contains_key("sonarr"))
            .unwrap_or(false)
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn withdrawal_reinstall_passes_dispatch_invariant_and_install_points_to_repair() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, previous_dir) = channel_dispatch_test_fixture(false);
    {
        let conn = af_db::get_conn().unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "sonarr", "nightly", "admin")
            .unwrap();
    }
    let admin = progress_test_user("admin", None);

    // Direct `install` on a withdrawn Nightly package returns 409 pointing to Repair (Reinstall).
    let resp_install = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "install",
        "installing",
        false,
        None,
        admin.clone(),
        HeaderMap::new(),
    )
    .await;
    let status_install = resp_install.status();
    let body_install = resp_install.into_body().collect().await.unwrap().to_bytes();
    let text_install = String::from_utf8_lossy(&body_install);
    assert_eq!(status_install, StatusCode::CONFLICT);
    assert!(
        text_install.contains("Repair (Reinstall)") && !text_install.contains("Use Update"),
        "withdrawn nightly 409 must point to Repair (Reinstall), got: {text_install}"
    );
    assert!(
        !af_services::package_job_snapshot()
            .unwrap()
            .active
            .contains_key("sonarr"),
        "refused withdrawn install must not start a job"
    );

    // Documented catalog-withdrawal Reinstall passes the dispatch invariant and starts a job.
    let resp = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "reinstall",
        "installing",
        false,
        None,
        admin,
        HeaderMap::new(),
    )
    .await;
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body).to_string();
    assert_eq!(
        status,
        StatusCode::OK,
        "withdrawal reinstall must start a job: {text}"
    );
    wait_sonarr_job_idle().await;
    let _ = std::env::set_current_dir(&previous_dir);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "current_thread")]
async fn confirmed_update_switch_passes_dispatch_with_app_updates_target() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, previous_dir) = channel_dispatch_test_fixture(true);
    {
        let conn = af_db::get_conn().unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "sonarr", "stable", "admin")
            .unwrap();
        af_db::set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
    }
    let stored = af_services::get_packages()
        .unwrap()
        .into_iter()
        .find(|p| p.name == "sonarr")
        .unwrap();
    assert_eq!(stored.status, "installed");
    let (disc, ch, sw) = resolve_dispatch_channel_params(&stored, "update");
    assert_eq!(ch, "nightly");
    assert!(sw, "fixture must be a pending Stable->Nightly switch");
    let key = af_services::workers::canonical_update_source_key("http://127.0.0.1:9", &disc);
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO app_updates(package_name, installed_version, latest_version, update_available, checked_at, last_error, source_key) VALUES ('sonarr', '4.0.14', '4.0.15-develop.1', 1, ?1, '', ?2)",
            rusqlite::params![chrono::Utc::now().to_rfc3339(), key],
        )
        .unwrap();
    }
    let admin = progress_test_user("admin", None);
    // Mismatched explicit target is refused with 409 by the provenance check.
    let resp_bad = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "update",
        "updating",
        false,
        Some("4.0.13".to_string()),
        admin.clone(),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_bad.status(), StatusCode::CONFLICT);
    // No explicit target: dispatch fills in app_updates.latest_version and starts the switch.
    let resp = crate::routes::marketplace::dispatch_package_lifecycle_with_target(
        "sonarr".to_string(),
        "update",
        "updating",
        false,
        None,
        admin,
        HeaderMap::new(),
    )
    .await;
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body).to_string();
    assert_eq!(
        status,
        StatusCode::OK,
        "confirmed update switch must start a job: {text}"
    );
    wait_sonarr_job_idle().await;
    let _ = std::env::set_current_dir(&previous_dir);
    let _ = std::fs::remove_dir_all(&root);
}
