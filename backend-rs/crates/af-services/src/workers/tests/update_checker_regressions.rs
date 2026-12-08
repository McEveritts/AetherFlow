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
