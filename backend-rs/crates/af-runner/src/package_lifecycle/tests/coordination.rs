use super::*;

#[tokio::test]
async fn direct_remove_reinstall_and_explicit_purge_share_durable_ingress_callbacks() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, path, conn, package) = fixture();
    let backend = FakeBackend::default();
    let (sender, _receiver) = mpsc::channel(32);
    let mut remove = CoordinatedOperation::admit(
        conn,
        request("remove"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    let terminal = remove.execute(&backend, &sender).await.unwrap();
    assert_eq!(terminal.status, "completed");
    assert_eq!(persisted(&remove.conn).0, terminal.job_id);
    assert_eq!(
        remove
            .conn
            .query_row("SELECT COUNT(*) FROM app_updates", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        remove
            .conn
            .query_row("SELECT COUNT(*) FROM app_ingress_configs", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let retained = af_db::load_lifecycle_ingress(&remove.conn, "syncthing")
        .unwrap()
        .unwrap();
    assert_eq!(retained.public_domain, "custom.example.test");
    assert!(!retained.tls_enabled);
    drop(remove);
    let mut install = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        request("install"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    assert_eq!(
        install.execute(&backend, &sender).await.unwrap().app_port,
        18384
    );
    assert_eq!(
        install
            .conn
            .query_row("SELECT listen_port FROM app_ingress_configs", [], |row| row
                .get::<_, i32>(0))
            .unwrap(),
        18384
    );
    drop(install);
    let mut purge = request("remove");
    purge.delete_data = true;
    let mut purge = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        purge,
        package,
        vec!["syncthing".into()],
    )
    .unwrap();
    assert_eq!(
        purge.execute(&backend, &sender).await.unwrap().status,
        "completed"
    );
    assert!(af_db::load_lifecycle_ingress(&purge.conn, "syncthing")
        .unwrap()
        .is_none());
    assert_eq!(
        *backend.calls.lock().unwrap(),
        vec![
            "script remove port=0 purge=false",
            "script install port=18384 purge=false",
            "script remove port=0 purge=true"
        ]
    );
    drop(purge);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn required_callback_and_script_failures_never_become_completed_receipts() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    for failure in [
        "retention",
        "installer",
        "service_restore",
        "invalid_port",
        "stop",
    ] {
        let (root, _, conn, package) = fixture();
        if failure == "retention" {
            conn.execute_batch("DROP TABLE app_updates").unwrap();
        }
        let backend = FakeBackend {
            fail_script: failure == "installer",
            fail_stop: failure == "stop",
            fail_restore: failure == "service_restore",
            runtime_port: if failure == "invalid_port" { 70000 } else { 0 },
            ..Default::default()
        };
        let (sender, _receiver) = mpsc::channel(32);
        let action = if failure == "retention" {
            "remove"
        } else {
            "update"
        };
        let mut operation =
            CoordinatedOperation::admit(conn, request(action), package, vec!["syncthing".into()])
                .unwrap();
        let receipt = operation.execute(&backend, &sender).await.unwrap();
        assert_eq!(receipt.status, "failed", "{failure}");
        let (_, status, category) = persisted(&operation.conn);
        assert_eq!(status, "failed");
        assert_eq!(
            category,
            if matches!(failure, "invalid_port" | "stop") {
                "preparation"
            } else {
                failure
            }
        );
        if failure == "retention" {
            assert_eq!(
                operation
                    .conn
                    .query_row("SELECT COUNT(*) FROM app_ingress_configs", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
        if failure == "installer" {
            assert!(backend
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|call| call == "start syncthing"));
            let stored = std::fs::read(operation.conn.path().unwrap()).unwrap();
            assert!(!String::from_utf8_lossy(&stored).contains("secret-do-not-persist"));
        }
        if failure == "invalid_port" {
            assert!(backend.calls.lock().unwrap().is_empty());
        }
        if failure == "stop" {
            assert_eq!(
                *backend.calls.lock().unwrap(),
                vec!["stop syncthing", "stop syncthing"]
            );
        }
        drop(operation);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn stream_disconnect_does_not_drop_worker_owner_or_required_callbacks() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, path, conn, package) = fixture();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let backend = FakeBackend {
        started: Some(started.clone()),
        release: Some(release.clone()),
        ..Default::default()
    };
    let operation =
        CoordinatedOperation::admit(conn, request("remove"), package, vec!["syncthing".into()])
            .unwrap();
    let identity = operation.request.lifecycle_job_id.clone();
    let (finished, done) = tokio::sync::oneshot::channel();
    let receiver = spawn_worker(request("remove"), move |_, sender| async move {
        let mut operation = operation;
        let result = operation.execute(&backend, &sender).await;
        let _ = finished.send(());
        result
    });
    started.notified().await;
    drop(receiver);
    let conn = Connection::open(&path).unwrap();
    lifecycle::reconcile_jobs(&conn, &path).unwrap();
    assert_eq!(persisted(&conn).1, "uninstalling");
    release.notify_one();
    done.await.unwrap();
    assert_eq!(persisted(&conn), (identity, "completed".into(), "".into()));
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM retained_app_ingress_configs",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn dropped_coordinator_is_interrupted_only_after_maintenance_lock_is_available() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, path, conn, package) = fixture();
    let operation =
        CoordinatedOperation::admit(conn, request("update"), package, vec!["syncthing".into()])
            .unwrap();
    let identity = operation.request.lifecycle_job_id.clone();
    let guard = crate::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    drop(operation);
    assert!(crate::acquire_lifecycle_admission_lock(Some(&root)).is_err());
    let conn = Connection::open(&path).unwrap();
    assert_eq!(persisted(&conn).1, "updating");
    drop(guard);
    let _admission = crate::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    lifecycle::reconcile_jobs(&conn, &path).unwrap();
    assert_eq!(persisted(&conn).1, "interrupted");
    assert!(lifecycle::finish_job(&conn, "syncthing", &identity, "update", true, "").is_err());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn afmp_sol_003_symlinked_sonarr_config_fails_closed_without_recording_port() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, _path, conn, _package) = fixture();
    conn.execute("DELETE FROM app_ingress_configs", []).unwrap();
    let sonarr_dir = root.join("var/lib/sonarr");
    std::fs::create_dir_all(&sonarr_dir).unwrap();
    let target_cfg = root.join("var/lib/sonarr-target-config.xml");
    std::fs::write(&target_cfg, "<Config><Port>8989</Port></Config>\n").unwrap();
    std::os::unix::fs::symlink(&target_cfg, sonarr_dir.join("config.xml")).unwrap();

    let package = Package {
        name: "sonarr".into(),
        service_name: "sonarr".into(),
        service_type: "systemd".into(),
        default_port: 8989,
        ..Default::default()
    };
    let mut req = PackageRunnerRequest {
        package_id: "sonarr".into(),
        action: "install".into(),
        script_name: "installpackage-sonarr".into(),
        app_port: 18989,
        ..Default::default()
    };
    let backend = FakeBackend::default();
    let (sender, _receiver) = mpsc::channel(32);
    let mut op = CoordinatedOperation::admit(
        conn,
        std::mem::take(&mut req),
        package,
        vec!["sonarr".into()],
    )
    .unwrap();
    let exec_res = op.execute(&backend, &sender).await;
    assert!(
        exec_res.is_err(),
        "Execute must fail closed at preflight when blueprint target is a symlink"
    );
    let (status, category): (String, String) = op
        .conn
        .query_row(
            "SELECT status, failure_category FROM package_lifecycle_jobs WHERE package_id='sonarr'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed");
    assert_eq!(category, "preflight");
    assert!(
        af_db::load_lifecycle_ingress(&op.conn, "sonarr")
            .unwrap()
            .is_none(),
        "app_ingress_configs must not record port 18989 when config.xml mutation fails"
    );
    assert_eq!(
        std::fs::read_to_string(&target_cfg).unwrap(),
        "<Config><Port>8989</Port></Config>\n"
    );
    drop(op);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn test_blueprint_config_rollback_on_target_certification_failure() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, _path, conn, _package) = fixture();
    let sonarr_package = Package {
        name: "sonarr".into(),
        service_name: "sonarr".into(),
        service_type: "systemd".into(),
        default_port: 8989,
        ..Default::default()
    };
    let config_file = root.join("var/lib/sonarr/config.xml");
    std::fs::create_dir_all(config_file.parent().unwrap()).unwrap();
    std::fs::write(
        &config_file,
        b"<Config><Port>8989</Port><ApiKey>PRE_OP_KEY</ApiKey></Config>\n",
    )
    .unwrap();

    let receipt_file = root.join("var/lib/sonarr/.af-version");
    std::fs::write(&receipt_file, b"2.0.0\n").unwrap();

    let req = PackageRunnerRequest {
        package_id: "sonarr".into(),
        action: "update".into(),
        script_name: "updatepackage-sonarr".into(),
        expected_target_version: Some("3.0.0".into()),
        app_port: 8989,
        ..Default::default()
    };

    struct BlueprintMutationBackend {
        root: PathBuf,
        config_file: PathBuf,
        receipt_file: PathBuf,
        stopped: Arc<std::sync::Mutex<bool>>,
    }
    impl LifecycleBackend for BlueprintMutationBackend {
        fn runtime_port(&self, _: &str) -> i32 {
            8989
        }
        fn available_port(&self, _: i32) -> bool {
            true
        }
        fn active<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
            Box::pin(async { Ok(true) })
        }
        fn quiescent<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
            let s = *self.stopped.lock().unwrap();
            Box::pin(async move { Ok(s) })
        }
        fn control<'a>(
            &'a self,
            _: &'a str,
            action: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            if action == "stop" {
                *self.stopped.lock().unwrap() = true;
            } else if action == "start" {
                *self.stopped.lock().unwrap() = false;
            }
            Box::pin(async { Ok(()) })
        }
        fn script<'a>(
            &'a self,
            _: &'a PackageRunnerRequest,
            _: &'a mpsc::Sender<String>,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                // Installer mutates blueprint config and writes receipt that mismatches target
                std::fs::write(
                    &self.config_file,
                    b"<Config><Port>8989</Port><ApiKey>MODIFIED_KEY</ApiKey></Config>\n",
                )
                .unwrap();
                std::fs::write(&self.receipt_file, b"2.5.0\n").unwrap();
                let bin = self.root.join("usr/bin/sonarr");
                let _ = std::fs::create_dir_all(bin.parent().unwrap());
                let _ = std::fs::write(&bin, b"#!/bin/sh\necho \"sonarr 2.5.0\"\n");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755));
                }
                Ok(())
            })
        }
    }

    let backend = BlueprintMutationBackend {
        root: root.clone(),
        config_file: config_file.clone(),
        receipt_file: receipt_file.clone(),
        stopped: Arc::new(std::sync::Mutex::new(false)),
    };

    let (sender, _receiver) = mpsc::channel(32);
    let mut op =
        CoordinatedOperation::admit(conn, req, sonarr_package, vec!["sonarr".into()]).unwrap();

    let receipt = op.execute(&backend, &sender).await.unwrap();
    assert_eq!(receipt.status, "failed");

    let (status, category): (String, String) = op
        .conn
        .query_row(
            "SELECT status, failure_category FROM package_lifecycle_jobs WHERE package_id='sonarr'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed");
    assert_eq!(category, "target_verification");

    // The blueprint config file MUST have been rolled back to PRE_OP_KEY!
    let rolled_back_config = std::fs::read_to_string(&config_file).unwrap();
    assert!(
        rolled_back_config.contains("PRE_OP_KEY"),
        "Blueprint config must be rolled back on certification failure, got: {}",
        rolled_back_config
    );
    assert!(
        !rolled_back_config.contains("MODIFIED_KEY"),
        "Modified blueprint config must not persist after certification failure"
    );

    // The receipt MUST have been rolled back to 2.0.0!
    let rolled_back_receipt = std::fs::read_to_string(&receipt_file).unwrap();
    assert_eq!(rolled_back_receipt.trim(), "2.0.0");

    drop(op);
    let _ = std::fs::remove_dir_all(root);
}
