use super::*;

#[tokio::test(flavor = "current_thread")]
async fn package_admission_reconciles_dead_same_package_before_catalog_validation() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, connection) = lifecycle_status_fixture();
    let package_id = "lifecycle-admission-fixture";
    let package = af_models::Package {
        name: package_id.into(),
        label: "Lifecycle admission fixture".into(),
        service_name: package_id.into(),
        lock_file: "/install/.lifecycle-admission-fixture.lock".into(),
        ..Default::default()
    };
    let catalog = root.join("catalog.json");
    let automation = root.join("automation.json");
    std::fs::write(&catalog, serde_json::to_vec(&vec![package]).unwrap()).unwrap();
    std::fs::write(&automation, "{}").unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", automation);
    std::env::set_var(
        "AETHERFLOW_RUNNER_SOCK",
        short_test_socket_path(&format!(
            "afr-{}.sock",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        )),
    );
    af_db::init_db().unwrap();
    let scripts = root.join("packages/package/install");
    std::fs::create_dir_all(&scripts).unwrap();
    let script_name = format!("installpackage-{package_id}");
    let script = scripts.join(&script_name);
    std::fs::write(&script, "#!/bin/sh\nexit 91\n").unwrap();
    let previous_directory = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    assert_eq!(
        af_runner::resolve_package_script_path("install", &script_name),
        Some(std::path::PathBuf::from("packages/package/install").join(&script_name))
    );
    assert!(af_services::try_start_package_job(
        af_services::PackageJobInfo {
            job_id: "abandoned-install".into(),
            package_id: package_id.into(),
            action: "install".into(),
            status: "installing".into(),
            progress: 20,
            last_line: String::new(),
            started_at: "fixture-start".into(),
            expected_target_version: None,
        }
    ));
    drop(af_services::take_package_job_lease(package_id, "abandoned-install").unwrap());
    assert_eq!(
        af_services::package_job_snapshot().unwrap().active[package_id].status,
        "installing"
    );
    let execution_blocked = af_services::PACKAGE_LIFECYCLE_MUTEX.lock().await;
    let guard = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let admission = dispatch_package_lifecycle(
        package_id.into(),
        "install",
        "installing",
        false,
        progress_test_user("admin", None),
        HeaderMap::new(),
    );
    tokio::pin!(admission);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(150), &mut admission)
            .await
            .is_err(),
        "admission must wait through a short-lived lock"
    );
    drop(guard);
    let response = admission.await;
    let response_status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(response_status, StatusCode::OK, "{payload}");
    let identity = payload["job_id"].as_str().unwrap();
    assert_ne!(identity, "abandoned-install");
    assert_eq!(
        af_services::package_job_snapshot().unwrap().active[package_id].job_id,
        identity
    );
    let rejected = dispatch_package_lifecycle(
        package_id.into(),
        "install",
        "installing",
        false,
        progress_test_user("admin", None),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert!(af_services::finish_package_job(
        package_id,
        "install",
        true,
        "late",
        "abandoned-install"
    )
    .is_none());
    af_services::finish_package_job(package_id, "install", true, "fixture done", identity).unwrap();
    drop(connection);
    std::env::set_current_dir(previous_directory).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    drop(execution_blocked);
}

#[tokio::test(flavor = "current_thread")]
async fn finalize_post_script_lifecycle_preserves_routing_on_required_failure() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use af_services::PackageJobFailure::{Configuration, ServiceRestore};

    let (root, conn) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    let original = AppIngressConfig {
        app_name: "sonarr".into(),
        public_domain: "custom.example.test".into(),
        external_access_enabled: false,
        tls_enabled: true,
        listen_port: 18989,
        ..Default::default()
    };
    af_db::set_app_ingress_config(&original).unwrap();
    af_db::archive_app_ingress_config("sonarr", false).unwrap();
    let retained = af_db::get_retained_app_ingress_config("sonarr").unwrap();
    af_db::set_app_ingress_config(&original).unwrap();
    let original = af_db::get_app_ingress_config("sonarr").unwrap().unwrap();

    let vhost = root.join("etc/apache2/sites-available/aetherflow-app-sonarr.conf");
    std::fs::create_dir_all(vhost.parent().unwrap()).unwrap();
    std::fs::write(&vhost, b"ProxyPass / http://127.0.0.1:18989/\n").unwrap();
    let blueprint_snapshots = af_runner::package_lifecycle::snapshot_blueprint_targets(
        "sonarr",
        &af_runner::PackageExecutionEnv {
            fs_root: Some(root.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let prior_vhost = std::fs::read(&vhost).unwrap();

    let job_id = "ingress-update";
    assert!(af_services::try_start_package_job(
        af_services::PackageJobInfo {
            job_id: job_id.into(),
            package_id: "sonarr".into(),
            action: "update".into(),
            status: "updating".into(),
            progress: 85,
            last_line: String::new(),
            started_at: "fixture-start".into(),
            expected_target_version: None,
        }
    ));
    conn.execute_batch(
        "CREATE TABLE ingress_writes(port INTEGER);
         CREATE TRIGGER count_ingress_update AFTER UPDATE ON app_ingress_configs
         BEGIN INSERT INTO ingress_writes VALUES (NEW.listen_port); END;
         CREATE TRIGGER fail_ingress_update AFTER UPDATE ON app_ingress_configs
         WHEN NEW.app_name = 'sonarr'
         BEGIN SELECT RAISE(ABORT, 'fixture rejected ingress update'); END;",
    )
    .unwrap();

    let units = ["sonarr".to_string()];
    let planned =
        af_db::plan_lifecycle_ingress("sonarr", 28989, "base.example.test", Some(&original))
            .unwrap()
            .unwrap();
    let writes = || {
        conn.query_row("SELECT count(*) FROM ingress_writes", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    let run = |blueprint_failed, status: &'static str| {
        let planned = planned.clone();
        finalize_post_script_lifecycle_with(
            &units,
            async move {
                if blueprint_failed {
                    Err("fixture vhost synchronization failed".into())
                } else {
                    Ok(Some(planned))
                }
            },
            |_, _| async { Ok(()) },
            move |_| status.into(),
            async { None },
            |cfg| af_db::set_app_ingress_config_for_lifecycle(cfg, job_id, "update"),
        )
    };
    for (blueprint_failed, status, expected_kind, cause) in [
        (
            true,
            "running",
            Configuration,
            "fixture vhost synchronization failed",
        ),
        (false, "stopped", ServiceRestore, "failed to remain active"),
        (
            false,
            "running",
            Configuration,
            "fixture rejected ingress update",
        ),
    ] {
        std::fs::write(&vhost, b"ProxyPass / http://127.0.0.1:28989/\n").unwrap();
        let failure = run(blueprint_failed, status).await.unwrap_err();
        assert_eq!(failure.kind, expected_kind);
        assert!(failure.message.contains(cause), "{}", failure.message);
        let (_, restore_error, restart_failures) =
            marketplace::handle_post_certification_finalization_failure_ext_with(
                "update",
                failure,
                "sonarr",
                &units,
                &[],
                &blueprint_snapshots,
                false,
                None,
                None,
                |_, _| async { Ok(()) },
                |_| "running".into(),
            )
            .await;
        assert!(restore_error.is_none());
        assert!(restart_failures.is_empty());
        assert_eq!(std::fs::read(&vhost).unwrap(), prior_vhost);
        assert_eq!(
            af_db::get_app_ingress_config("sonarr").unwrap(),
            Some(original.clone())
        );
        assert_eq!(
            af_db::get_retained_app_ingress_config("sonarr").unwrap(),
            retained
        );
        assert_eq!(writes(), 0);
    }

    conn.execute_batch("DROP TRIGGER fail_ingress_update")
        .unwrap();
    std::fs::write(&vhost, b"ProxyPass / http://127.0.0.1:28989/\n").unwrap();
    run(false, "running").await.unwrap();
    let committed = af_db::get_app_ingress_config("sonarr").unwrap().unwrap();
    assert_eq!(committed.listen_port, 28989);
    assert_eq!(committed.public_domain, original.public_domain);
    assert_eq!(
        committed.external_access_enabled,
        original.external_access_enabled
    );
    assert_eq!(committed.tls_enabled, original.tls_enabled);
    assert_eq!(writes(), 1);
    af_services::finish_package_job("sonarr", "update", true, "done", job_id).unwrap();
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn package_ingress_callbacks_require_the_current_lifecycle_owner() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, connection) = lifecycle_status_fixture();
    af_db::init_db().unwrap();
    let job = |identity: &str, action: &str, status: &str| af_services::PackageJobInfo {
        job_id: identity.into(),
        package_id: "sonarr".into(),
        action: action.into(),
        status: status.into(),
        progress: 20,
        last_line: String::new(),
        started_at: "fixture-start".into(),
        expected_target_version: None,
    };
    assert!(af_services::try_start_package_job(job(
        "ingress-install",
        "install",
        "installing"
    )));
    finalize_post_script_lifecycle_with(
        &[],
        async {
            af_db::plan_lifecycle_ingress("sonarr", 18989, "example.com", None)
                .map_err(|err| err.to_string())
        },
        |_, _| async { Ok(()) },
        |_| unreachable!(),
        async { None },
        |cfg| af_db::set_app_ingress_config_for_lifecycle(cfg, "ingress-install", "install"),
    )
    .await
    .unwrap();
    let ingress = af_db::get_app_ingress_config("sonarr").unwrap().unwrap();
    assert_eq!(ingress.listen_port, 18989);
    assert!(af_db::set_app_ingress_config(&ingress).is_err());
    assert!(
        af_db::set_app_ingress_config_for_lifecycle(&ingress, "wrong-owner", "install").is_err()
    );
    af_services::finish_package_job("sonarr", "install", true, "done", "ingress-install").unwrap();
    assert!(af_services::try_start_package_job(job(
        "ingress-remove",
        "remove",
        "uninstalling"
    )));
    assert!(af_db::archive_app_ingress_config("sonarr", false).is_err());
    assert!(
        af_db::archive_app_ingress_config_for_lifecycle("sonarr", false, "ingress-install")
            .is_err()
    );
    af_db::archive_app_ingress_config_for_lifecycle("sonarr", false, "ingress-remove").unwrap();
    assert!(af_db::get_app_ingress_config("sonarr").unwrap().is_none());
    assert_eq!(
        load_authoritative_app_ingress_config("sonarr")
            .unwrap()
            .unwrap()
            .listen_port,
        18989
    );
    af_services::finish_package_job("sonarr", "remove", true, "done", "ingress-remove").unwrap();
    drop(connection);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn test_system_update_blocks_package_lifecycle_until_terminal() {
    let status = |completed: bool| af_models::SelfUpdateJobStatus {
        status: if completed { "succeeded" } else { "running" }.to_string(),
        completed,
        success: completed,
        job_unit: "aetherflow-self-update-deploy-nightly-0123abcd.service".to_string(),
        error: String::new(),
        exit_code: if completed { Some(0) } else { None },
    };
    assert!(
        system_update_lifecycle_block_with(|| async { Ok(status(false)) })
            .await
            .is_some()
    );
    let running = system_update_lifecycle_block_with(|| async { Ok(status(false)) })
        .await
        .expect("running updater must block lifecycle jobs");
    assert!(running.to_string().contains("in progress"));
    let unavailable = system_update_lifecycle_block_with(|| async {
        Err(anyhow::anyhow!("runner socket connection refused"))
    })
    .await
    .expect("unknown status for a launched updater fails closed");
    assert!(unavailable.to_string().contains("unavailable"));
    assert!(
        system_update_lifecycle_block_with(|| async { Ok(status(true)) })
            .await
            .is_none()
    );
    assert!(system_update_lifecycle_block_with(|| async {
        Err(anyhow::anyhow!("self-update job 'x' not found"))
    })
    .await
    .is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn package_remove_cleans_managed_apache_vhosts_under_fs_root() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let (root, connection) = lifecycle_status_fixture();
    std::env::remove_var("AETHERFLOW_CONFIG_ROOT");
    std::env::set_var("AETHERFLOW_HOSTS_FILE", root.join("etc/hosts"));
    std::env::set_var("AETHERFLOW_LAN_IP", "127.0.0.1");
    std::env::set_var(
        "AETHERFLOW_RUNNER_SOCK",
        short_test_socket_path(&format!(
            "afr-{}.sock",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        )),
    );
    af_db::init_db().unwrap();

    let hosts_file = root.join("etc/hosts");
    std::fs::create_dir_all(hosts_file.parent().unwrap()).unwrap();
    std::fs::write(&hosts_file, "127.0.0.1 localhost\n").unwrap();

    let sites_avail = root.join("etc/apache2/sites-available");
    let sites_en = root.join("etc/apache2/sites-enabled");
    std::fs::create_dir_all(&sites_avail).unwrap();
    std::fs::create_dir_all(&sites_en).unwrap();

    let sonarr_app_avail = sites_avail.join("aetherflow-app-sonarr.conf");
    let sonarr_app_en = sites_en.join("aetherflow-app-sonarr.conf");
    let sonarr_ext_avail = sites_avail.join("aetherflow-ext-sonarr.conf");
    let sonarr_ext_en = sites_en.join("aetherflow-ext-sonarr.conf");
    let sonarr_ssl_en = sites_en.join("aetherflow-ext-sonarr-le-ssl.conf");
    let legacy_avail = sites_avail.join("sonarr.conf");
    let radarr_app_avail = sites_avail.join("aetherflow-app-radarr.conf");
    let radarr_app_en = sites_en.join("aetherflow-app-radarr.conf");

    std::fs::write(&sonarr_app_avail, "# managed sonarr internal\n").unwrap();
    std::fs::write(&sonarr_ext_avail, "# managed sonarr external\n").unwrap();
    std::fs::write(&legacy_avail, "# legacy sonarr\n").unwrap();
    std::fs::write(&radarr_app_avail, "# managed radarr internal\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-app-sonarr.conf",
            &sonarr_app_en,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-ext-sonarr.conf",
            &sonarr_ext_en,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-ext-sonarr-le-ssl.conf",
            &sonarr_ssl_en,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-app-radarr.conf",
            &radarr_app_en,
        )
        .unwrap();
    }

    let lock_file = root.join("install/.sonarr.lock");
    std::fs::create_dir_all(lock_file.parent().unwrap()).unwrap();
    std::fs::write(&lock_file, b"installed\n").unwrap();

    let pkg = af_models::Package {
        name: "sonarr".into(),
        label: "Sonarr".into(),
        service_name: "sonarr".into(),
        lock_file: "/install/.sonarr.lock".into(),
        default_port: 8989,
        status: "installed".into(),
        ..Default::default()
    };
    let catalog = root.join("catalog.json");
    let automation = root.join("automation.json");
    std::fs::write(&catalog, serde_json::to_vec(&vec![pkg]).unwrap()).unwrap();
    std::fs::write(&automation, "{}").unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    std::env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);

    let remove_scripts = root.join("packages/package/remove");
    std::fs::create_dir_all(&remove_scripts).unwrap();
    std::fs::write(
        remove_scripts.join("removepackage-sonarr"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();

    let previous_directory = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    let admin = progress_test_user("admin", None);
    let response = dispatch_package_lifecycle_with_target(
        "sonarr".into(),
        "remove",
        "uninstalling",
        false,
        None,
        admin,
        HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let job_id = body["job_id"].as_str().unwrap().to_string();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(10));
        loop {
            if let Some(outcome) = af_services::get_package_job_outcome("sonarr") {
                if outcome.job_id == job_id {
                    let _finished = af_services::PACKAGE_LIFECYCLE_MUTEX.lock().await;
                    break outcome;
                }
            }
            interval.tick().await;
        }
    })
    .await
    .expect("remove job must settle");

    assert_eq!(
        outcome.status, "completed",
        "expected package remove to succeed, got: {:?}",
        outcome
    );

    for removed in [
        &sonarr_app_avail,
        &sonarr_app_en,
        &sonarr_ext_avail,
        &sonarr_ext_en,
        &sonarr_ssl_en,
    ] {
        assert!(
            matches!(
                std::fs::symlink_metadata(removed),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound
            ),
            "expected {} to be removed",
            removed.display()
        );
    }
    assert_eq!(
        std::fs::read_to_string(&legacy_avail).unwrap(),
        "# legacy sonarr\n"
    );
    assert_eq!(
        std::fs::read_to_string(&radarr_app_avail).unwrap(),
        "# managed radarr internal\n"
    );
    assert!(std::fs::symlink_metadata(&radarr_app_en).is_ok());

    drop(connection);
    std::env::set_current_dir(previous_directory).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
