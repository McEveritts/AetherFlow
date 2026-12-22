use super::*;

#[tokio::test]
async fn test_coordinated_operation_quiesce_restore_restart_order() {
    let _env_lock = crate::ENV_TEST_MUTEX.lock().await;

    // Sub-scenario A: Script failure order
    // Expected: stop -> script -> stop -> rollback -> start -> active
    {
        let (root, _path, conn, _) = test_fixture();
        let opt_dir = root.join("opt/syncthing-order-script-fail");
        std::fs::create_dir_all(&opt_dir).unwrap();
        let receipt_file = opt_dir.join(".af-version");
        std::fs::write(&receipt_file, b"1.0.0\n").unwrap();

        let package = Package {
            name: "syncthing-order-script-fail".into(),
            service_name: "syncthing-order-script-fail".into(),
            service_type: "systemd".into(),
            default_port: 8384,
            ..Default::default()
        };

        let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let events_for_hook = events.clone();

        let _rollback_hook = RollbackHookGuard::set(move |snaps| {
            if snaps.iter().any(|s| {
                s.path
                    .to_string_lossy()
                    .contains("syncthing-order-script-fail")
            }) {
                events_for_hook.lock().unwrap().push("rollback".to_string());
            }
        });

        struct OrderScriptFailBackend {
            events: Arc<std::sync::Mutex<Vec<String>>>,
            receipt_file: PathBuf,
            receipt_at_start: Arc<std::sync::Mutex<Option<String>>>,
        }
        impl LifecycleBackend for OrderScriptFailBackend {
            fn runtime_port(&self, _: &str) -> i32 {
                8384
            }
            fn available_port(&self, _: i32) -> bool {
                true
            }
            fn active<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
                let rolled_back = self
                    .events
                    .lock()
                    .unwrap()
                    .contains(&"rollback".to_string());
                if rolled_back {
                    self.events.lock().unwrap().push("active".to_string());
                }
                Box::pin(async { Ok(true) })
            }
            fn quiescent<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
                let events = self.events.lock().unwrap();
                let last_stop = events.iter().rposition(|e| e == "stop");
                let last_start = events.iter().rposition(|e| e == "start");
                let is_q = match (last_stop, last_start) {
                    (Some(s), Some(st)) => s > st,
                    (Some(_), None) => true,
                    _ => false,
                };
                Box::pin(async move { Ok(is_q) })
            }
            fn control<'a>(
                &'a self,
                _: &'a str,
                action: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, Result<()>> {
                self.events.lock().unwrap().push(action.to_string());
                if action == "start" {
                    let content = std::fs::read_to_string(&self.receipt_file).ok();
                    *self.receipt_at_start.lock().unwrap() = content;
                }
                Box::pin(async { Ok(()) })
            }
            fn script<'a>(
                &'a self,
                _: &'a PackageRunnerRequest,
                _: &'a mpsc::Sender<String>,
            ) -> BoxFuture<'a, Result<()>> {
                self.events.lock().unwrap().push("script".to_string());
                let rf = self.receipt_file.clone();
                Box::pin(async move {
                    std::fs::write(&rf, b"2.0.0-broken\n").unwrap();
                    anyhow::bail!("simulated installer failure")
                })
            }
        }

        let receipt_at_start = Arc::new(std::sync::Mutex::new(None));
        let backend = OrderScriptFailBackend {
            events: events.clone(),
            receipt_file: receipt_file.clone(),
            receipt_at_start: receipt_at_start.clone(),
        };

        let req = PackageRunnerRequest {
            package_id: "syncthing-order-script-fail".into(),
            action: "update".into(),
            script_name: "updatepackage-syncthing".into(),
            app_port: 8384,
            expected_target_version: Some("2.0.0".into()),
            ..Default::default()
        };

        let mut op = CoordinatedOperation::admit(
            conn,
            req,
            package,
            vec!["syncthing-order-script-fail".into()],
        )
        .unwrap();
        let (sender, _receiver) = mpsc::channel(32);
        let receipt = op.execute(&backend, &sender).await.unwrap();
        assert_eq!(receipt.status, "failed");

        drop(_rollback_hook);

        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["stop", "script", "stop", "rollback", "start", "active"],
            "Script failure must follow exact order: stop -> script -> stop -> rollback -> start -> active"
        );

        // Assert rollback_operation_state ALWAYS happens before final service restart and verification
        let rollback_pos = recorded.iter().position(|e| e == "rollback").unwrap();
        let final_start_pos = recorded.iter().rposition(|e| e == "start").unwrap();
        let final_active_pos = recorded.iter().rposition(|e| e == "active").unwrap();
        assert!(
            rollback_pos < final_start_pos,
            "rollback_operation_state MUST occur before final service restart"
        );
        assert!(
            final_start_pos < final_active_pos,
            "Final service restart MUST occur before active verification"
        );

        // Verify receipt was restored on disk BEFORE start was called!
        assert_eq!(
            receipt_at_start.lock().unwrap().as_deref(),
            Some("1.0.0\n"),
            "Receipt on disk must be restored before service restart executes"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    // Sub-scenario B: Certification failure order
    // Expected: stop -> script -> start -> certify_fail -> stop -> rollback -> start -> active
    {
        let (root, _path, conn, _) = test_fixture();
        let opt_dir = root.join("opt/syncthing-order-cert-fail");
        std::fs::create_dir_all(&opt_dir).unwrap();
        let receipt_file = opt_dir.join(".af-version");
        std::fs::write(&receipt_file, b"1.0.0\n").unwrap();

        let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let events_for_rb = events.clone();
        let events_for_cf = events.clone();

        let _rollback_hook = RollbackHookGuard::set(move |snaps| {
            if snaps.iter().any(|s| {
                s.path
                    .to_string_lossy()
                    .contains("syncthing-order-cert-fail")
            }) {
                events_for_rb.lock().unwrap().push("rollback".to_string());
            }
        });
        let _certify_hook = CertifyFailHookGuard::set(move |pkg| {
            if pkg == "syncthing-order-cert-fail" {
                events_for_cf
                    .lock()
                    .unwrap()
                    .push("certify_fail".to_string());
            }
        });

        struct OrderCertFailBackend {
            events: Arc<std::sync::Mutex<Vec<String>>>,
            receipt_file: PathBuf,
            receipts_at_start: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl LifecycleBackend for OrderCertFailBackend {
            fn runtime_port(&self, _: &str) -> i32 {
                8384
            }
            fn available_port(&self, _: i32) -> bool {
                true
            }
            fn active<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
                let rolled_back = self
                    .events
                    .lock()
                    .unwrap()
                    .contains(&"rollback".to_string());
                if rolled_back {
                    self.events.lock().unwrap().push("active".to_string());
                }
                Box::pin(async { Ok(true) })
            }
            fn quiescent<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
                let events = self.events.lock().unwrap();
                let last_stop = events.iter().rposition(|e| e == "stop");
                let last_start = events.iter().rposition(|e| e == "start");
                let is_q = match (last_stop, last_start) {
                    (Some(s), Some(st)) => s > st,
                    (Some(_), None) => true,
                    _ => false,
                };
                Box::pin(async move { Ok(is_q) })
            }
            fn control<'a>(
                &'a self,
                _: &'a str,
                action: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, Result<()>> {
                self.events.lock().unwrap().push(action.to_string());
                if action == "start" {
                    let content = std::fs::read_to_string(&self.receipt_file).unwrap_or_default();
                    self.receipts_at_start.lock().unwrap().push(content);
                }
                Box::pin(async { Ok(()) })
            }
            fn script<'a>(
                &'a self,
                _: &'a PackageRunnerRequest,
                _: &'a mpsc::Sender<String>,
            ) -> BoxFuture<'a, Result<()>> {
                self.events.lock().unwrap().push("script".to_string());
                let rf = self.receipt_file.clone();
                Box::pin(async move {
                    // Installer succeeds but writes version 1.5.0 which mismatches expected target 2.0.0
                    std::fs::write(&rf, b"1.5.0\n").unwrap();
                    Ok(())
                })
            }
        }

        let receipts_at_start = Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = OrderCertFailBackend {
            events: events.clone(),
            receipt_file: receipt_file.clone(),
            receipts_at_start: receipts_at_start.clone(),
        };

        let syncthing_package = Package {
            name: "syncthing-order-cert-fail".into(),
            service_name: "syncthing-order-cert-fail".into(),
            service_type: "systemd".into(),
            default_port: 8384,
            ..Default::default()
        };

        let req = PackageRunnerRequest {
            package_id: "syncthing-order-cert-fail".into(),
            action: "update".into(),
            script_name: "updatepackage-syncthing".into(),
            app_port: 8384,
            expected_target_version: Some("2.0.0".into()),
            ..Default::default()
        };

        let mut op = CoordinatedOperation::admit(
            conn,
            req,
            syncthing_package,
            vec!["syncthing-order-cert-fail".into()],
        )
        .unwrap();
        let (sender, _receiver) = mpsc::channel(32);
        let receipt = op.execute(&backend, &sender).await.unwrap();
        assert_eq!(receipt.status, "failed");

        drop(_certify_hook);
        drop(_rollback_hook);

        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["stop", "script", "start", "certify_fail", "stop", "rollback", "start", "active"],
            "Certification failure must follow exact order: stop -> script -> start -> certify_fail -> stop -> rollback -> start -> active"
        );

        // Assert rollback_operation_state ALWAYS happens before final service restart and verification
        let rollback_pos = recorded.iter().position(|e| e == "rollback").unwrap();
        let final_start_pos = recorded.iter().rposition(|e| e == "start").unwrap();
        let final_active_pos = recorded.iter().rposition(|e| e == "active").unwrap();
        assert!(
            rollback_pos < final_start_pos,
            "rollback_operation_state MUST occur before final service restart"
        );
        assert!(
            final_start_pos < final_active_pos,
            "Final service restart MUST occur before active verification"
        );

        // First start saw installer version 1.5.0, but final restart saw restored version 1.0.0!
        let starts = receipts_at_start.lock().unwrap().clone();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0], "1.5.0\n");
        assert_eq!(
            starts[1], "1.0.0\n",
            "Final service restart must see restored pre-op receipt"
        );

        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn test_restore_and_restart_units_quiesce_failure_gates_restoration_and_restart() {
    let _env_lock = crate::ENV_TEST_MUTEX.lock().await;

    struct QuiesceFailBackend {
        events: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl LifecycleBackend for QuiesceFailBackend {
        fn runtime_port(&self, _: &str) -> i32 {
            8080
        }
        fn available_port(&self, _: i32) -> bool {
            true
        }
        fn active<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
            self.events.lock().unwrap().push("active".to_string());
            Box::pin(async { Ok(true) })
        }
        fn control<'a>(
            &'a self,
            _: &'a str,
            action: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            self.events.lock().unwrap().push(action.to_string());
            if action == "stop" {
                Box::pin(async { anyhow::bail!("systemctl stop failed deliberately") })
            } else {
                Box::pin(async { Ok(()) })
            }
        }
        fn script<'a>(
            &'a self,
            _: &'a PackageRunnerRequest,
            _: &'a mpsc::Sender<String>,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let backend = QuiesceFailBackend {
        events: events.clone(),
    };

    let rollback_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rb_called_hook = rollback_called.clone();
    let _rollback_hook = RollbackHookGuard::set(move |_| {
        rb_called_hook.store(true, std::sync::atomic::Ordering::SeqCst);
    });

    let stopped = vec!["mock-unit.service".to_string()];
    let mut receipt_restore_error = None;
    let mut restart_failures = Vec::new();

    CoordinatedOperation::restore_and_restart_units(
        &backend,
        "job-quiesce-fail",
        "mockpkg",
        &stopped,
        &stopped,
        &[],
        &[],
        &mut receipt_restore_error,
        &mut restart_failures,
        false,
        true,
    )
    .await;

    drop(_rollback_hook);

    // 1. rollback_operation_state must NOT have been called!
    assert!(
        !rollback_called.load(std::sync::atomic::Ordering::SeqCst),
        "Rollback must be gated on successful quiescence"
    );

    // 2. Services must NOT have been restarted!
    let recorded = events.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec!["stop"],
        "Backend must only receive stop, never start or active verification"
    );

    // 3. receipt_restore_error must indicate quiescence failure
    let r_err =
        receipt_restore_error.expect("receipt_restore_error must be set on quiesce failure");
    assert!(r_err.contains(
        "Skipped snapshot restoration because service quiescence failed (incomplete-rollback)"
    ));

    // 4. restart_failures must contain the stop failure
    assert!(!restart_failures.is_empty());
    assert!(restart_failures[0].contains("stop before restoration failed"));
}
