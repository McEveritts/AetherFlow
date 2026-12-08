use super::*;

#[tokio::test]
async fn test_rollback_quiesces_initially_inactive_unit_started_during_install() {
    let _env_lock = crate::ENV_TEST_MUTEX.lock().await;

    let (root, _path, conn, _) = test_fixture();
    let opt_dir = root.join("opt/test-multi-unit");
    std::fs::create_dir_all(&opt_dir).unwrap();
    let receipt_file = opt_dir.join(".af-version");
    std::fs::write(&receipt_file, b"1.0.0\n").unwrap();

    let package = Package {
        name: "test-multi-unit".into(),
        service_name: "unit-a.service".into(),
        service_type: "systemd".into(),
        default_port: 8384,
        ..Default::default()
    };

    let unit_a_active = Arc::new(std::sync::Mutex::new(true));
    let unit_b_active = Arc::new(std::sync::Mutex::new(false));
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    let hook_events = events.clone();
    let hook_a = unit_a_active.clone();
    let hook_b = unit_b_active.clone();

    let _rollback_hook = RollbackHookGuard::set(move |snaps| {
        if snaps
            .iter()
            .any(|s| s.path.to_string_lossy().contains("test-multi-unit"))
        {
            let a_is_active = *hook_a.lock().unwrap();
            let b_is_active = *hook_b.lock().unwrap();
            assert!(
                !a_is_active,
                "unit-a.service must be inactive BEFORE rollback_operation_state"
            );
            assert!(
                !b_is_active,
                "unit-b.service must be inactive BEFORE rollback_operation_state"
            );
            hook_events.lock().unwrap().push("rollback".to_string());
        }
    });

    struct MultiUnitBackend {
        events: Arc<std::sync::Mutex<Vec<String>>>,
        unit_a_active: Arc<std::sync::Mutex<bool>>,
        unit_b_active: Arc<std::sync::Mutex<bool>>,
    }

    impl LifecycleBackend for MultiUnitBackend {
        fn runtime_port(&self, _: &str) -> i32 {
            8384
        }
        fn available_port(&self, _: i32) -> bool {
            true
        }
        fn active<'a>(&'a self, unit: &'a str) -> BoxFuture<'a, Result<bool>> {
            let is_act = match unit {
                "unit-a.service" => *self.unit_a_active.lock().unwrap(),
                "unit-b.service" => *self.unit_b_active.lock().unwrap(),
                _ => false,
            };
            self.events
                .lock()
                .unwrap()
                .push(format!("active:{}:{}", unit, is_act));
            Box::pin(async move { Ok(is_act) })
        }
        fn control<'a>(
            &'a self,
            unit: &'a str,
            action: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{}", action, unit));
            match action {
                "stop" => {
                    if unit == "unit-a.service" {
                        *self.unit_a_active.lock().unwrap() = false;
                    } else if unit == "unit-b.service" {
                        *self.unit_b_active.lock().unwrap() = false;
                    }
                }
                "start" => {
                    if unit == "unit-a.service" {
                        *self.unit_a_active.lock().unwrap() = true;
                    } else if unit == "unit-b.service" {
                        *self.unit_b_active.lock().unwrap() = true;
                    }
                }
                _ => {}
            }
            Box::pin(async { Ok(()) })
        }
        fn script<'a>(
            &'a self,
            _: &'a PackageRunnerRequest,
            _: &'a mpsc::Sender<String>,
        ) -> BoxFuture<'a, Result<()>> {
            self.events.lock().unwrap().push("script".to_string());
            // Installer script starts initially-inactive unit-b.service
            *self.unit_b_active.lock().unwrap() = true;
            self.events
                .lock()
                .unwrap()
                .push("script_started:unit-b.service".to_string());
            // Then script fails
            Box::pin(async { anyhow::bail!("installer failed deliberately") })
        }
    }

    let backend = MultiUnitBackend {
        events: events.clone(),
        unit_a_active: unit_a_active.clone(),
        unit_b_active: unit_b_active.clone(),
    };

    let req = PackageRunnerRequest {
        package_id: "test-multi-unit".into(),
        action: "update".into(),
        script_name: "updatepackage-test-multi".into(),
        app_port: 8384,
        expected_target_version: Some("2.0.0".into()),
        ..Default::default()
    };

    let mut op = CoordinatedOperation::admit(
        conn,
        req,
        package,
        vec!["unit-a.service".into(), "unit-b.service".into()],
    )
    .unwrap();

    let (sender, _receiver) = mpsc::channel(32);
    let receipt = op.execute(&backend, &sender).await.unwrap();
    assert_eq!(receipt.status, "failed");

    drop(_rollback_hook);

    let recorded = events.lock().unwrap().clone();

    // 1. Rollback must have occurred
    let rollback_pos = recorded
        .iter()
        .position(|e| e == "rollback")
        .expect("Rollback must be recorded");

    // 2. Both unit-a and unit-b must have been stopped BEFORE rollback
    let stop_a_quiesce = recorded[..rollback_pos]
        .iter()
        .rposition(|e| e == "stop:unit-a.service")
        .expect("unit-a must be stopped before rollback");
    let stop_b_quiesce = recorded[..rollback_pos]
        .iter()
        .rposition(|e| e == "stop:unit-b.service")
        .expect("unit-b must be stopped before rollback");
    assert!(stop_a_quiesce < rollback_pos);
    assert!(stop_b_quiesce < rollback_pos);

    // 3. ONLY unit-a.service must be restarted after rollback
    let starts_after_rollback: Vec<_> = recorded[rollback_pos..]
        .iter()
        .filter(|e| e.starts_with("start:"))
        .cloned()
        .collect();
    assert_eq!(
        starts_after_rollback,
        vec!["start:unit-a.service"],
        "Only initially-active unit-a must be restarted"
    );

    // 4. Verify final active states: unit-a is active, unit-b remains inactive
    assert!(
        *unit_a_active.lock().unwrap(),
        "unit-a must be active after restoration"
    );
    assert!(
        !*unit_b_active.lock().unwrap(),
        "unit-b must remain inactive after restoration"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn test_running_oneshot_quiesced_on_rollback_and_not_restarted() {
    let _env_lock = crate::ENV_TEST_MUTEX.lock().await;

    let (root, _path, conn, _) = test_fixture();
    let opt_dir = root.join("opt/test-oneshot");
    std::fs::create_dir_all(&opt_dir).unwrap();
    let receipt_file = opt_dir.join(".af-version");
    std::fs::write(&receipt_file, b"1.0.0\n").unwrap();

    let package = Package {
        name: "test-oneshot".into(),
        service_name: "recyclarr.timer".into(),
        service_type: "systemd".into(),
        default_port: 8585,
        ..Default::default()
    };

    let timer_active = Arc::new(std::sync::Mutex::new(true));
    let oneshot_active = Arc::new(std::sync::Mutex::new(true)); // oneshot is currently running!
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    let hook_events = events.clone();
    let hook_timer = timer_active.clone();
    let hook_oneshot = oneshot_active.clone();

    let _rollback_hook = RollbackHookGuard::set(move |snaps| {
        if snaps
            .iter()
            .any(|s| s.path.to_string_lossy().contains("test-oneshot"))
        {
            let timer_is_active = *hook_timer.lock().unwrap();
            let oneshot_is_active = *hook_oneshot.lock().unwrap();
            assert!(
                !timer_is_active,
                "recyclarr.timer must be inactive BEFORE rollback"
            );
            assert!(
                !oneshot_is_active,
                "recyclarr oneshot must be inactive BEFORE rollback"
            );
            hook_events.lock().unwrap().push("rollback".to_string());
        }
    });

    struct OneshotBackend {
        events: Arc<std::sync::Mutex<Vec<String>>>,
        timer_active: Arc<std::sync::Mutex<bool>>,
        oneshot_active: Arc<std::sync::Mutex<bool>>,
    }

    impl LifecycleBackend for OneshotBackend {
        fn runtime_port(&self, _: &str) -> i32 {
            8585
        }
        fn available_port(&self, _: i32) -> bool {
            true
        }
        fn active<'a>(&'a self, unit: &'a str) -> BoxFuture<'a, Result<bool>> {
            let is_act = match unit {
                "recyclarr.timer" => *self.timer_active.lock().unwrap(),
                "recyclarr" => *self.oneshot_active.lock().unwrap(),
                _ => false,
            };
            self.events
                .lock()
                .unwrap()
                .push(format!("active:{}:{}", unit, is_act));
            Box::pin(async move { Ok(is_act) })
        }
        fn control<'a>(
            &'a self,
            unit: &'a str,
            action: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{}", action, unit));
            match action {
                "stop" => {
                    if unit == "recyclarr.timer" {
                        *self.timer_active.lock().unwrap() = false;
                    } else if unit == "recyclarr" {
                        *self.oneshot_active.lock().unwrap() = false;
                    }
                }
                "start" => {
                    if unit == "recyclarr.timer" {
                        *self.timer_active.lock().unwrap() = true;
                    } else if unit == "recyclarr" {
                        *self.oneshot_active.lock().unwrap() = true;
                    }
                }
                _ => {}
            }
            Box::pin(async { Ok(()) })
        }
        fn script<'a>(
            &'a self,
            _: &'a PackageRunnerRequest,
            _: &'a mpsc::Sender<String>,
        ) -> BoxFuture<'a, Result<()>> {
            self.events.lock().unwrap().push("script".to_string());
            // Installer script starts running oneshot again
            *self.oneshot_active.lock().unwrap() = true;
            self.events
                .lock()
                .unwrap()
                .push("script_started:recyclarr".to_string());
            // Then fails
            Box::pin(async { anyhow::bail!("installer failed deliberately") })
        }
    }

    let backend = OneshotBackend {
        events: events.clone(),
        timer_active: timer_active.clone(),
        oneshot_active: oneshot_active.clone(),
    };

    let req = PackageRunnerRequest {
        package_id: "test-oneshot".into(),
        action: "update".into(),
        script_name: "updatepackage-test-oneshot".into(),
        app_port: 8585,
        expected_target_version: Some("2.0.0".into()),
        ..Default::default()
    };

    let mut op = CoordinatedOperation::admit(
        conn,
        req,
        package,
        vec!["recyclarr.timer".into(), "recyclarr".into()],
    )
    .unwrap();

    let (sender, _receiver) = mpsc::channel(32);
    let receipt = op.execute(&backend, &sender).await.unwrap();
    assert_eq!(receipt.status, "failed");

    drop(_rollback_hook);

    let recorded = events.lock().unwrap().clone();

    // 1. Both timer and running oneshot must be stopped before script execution (pre-operation)
    let script_pos = recorded
        .iter()
        .position(|e| e == "script")
        .expect("Script must run");
    assert!(recorded[..script_pos].contains(&"stop:recyclarr.timer".to_string()));
    assert!(recorded[..script_pos].contains(&"stop:recyclarr".to_string()));

    // 2. Rollback must have occurred
    let rollback_pos = recorded
        .iter()
        .position(|e| e == "rollback")
        .expect("Rollback must be recorded");

    // 3. During rollback quiescence, running oneshot is stopped
    let stop_oneshot_quiesce = recorded[script_pos..rollback_pos]
        .iter()
        .rposition(|e| e == "stop:recyclarr");
    assert!(
        stop_oneshot_quiesce.is_some(),
        "Running oneshot recyclarr must be stopped during rollback quiescence"
    );

    // 4. ONLY recyclarr.timer is restarted after rollback; recyclarr oneshot is NOT restarted!
    let starts_after_rollback: Vec<_> = recorded[rollback_pos..]
        .iter()
        .filter(|e| e.starts_with("start:"))
        .cloned()
        .collect();
    assert_eq!(
        starts_after_rollback,
        vec!["start:recyclarr.timer".to_string()],
        "Only recyclarr.timer should be restarted, not oneshot"
    );

    // 5. Final states
    assert!(
        *timer_active.lock().unwrap(),
        "recyclarr.timer must be active"
    );
    assert!(
        !*oneshot_active.lock().unwrap(),
        "recyclarr oneshot must be inactive"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn test_unit_in_transitional_state_stopped_before_op_and_restarted_on_rollback() {
    let _env_lock = crate::ENV_TEST_MUTEX.lock().await;

    // Verify parse_systemd_active_state directly: only "active" is true
    assert!(parse_systemd_active_state("active").unwrap());
    assert!(!parse_systemd_active_state("activating").unwrap());
    assert!(!parse_systemd_active_state("reloading").unwrap());
    assert!(!parse_systemd_active_state("deactivating").unwrap());
    assert!(!parse_systemd_active_state("inactive").unwrap());
    assert!(!parse_systemd_active_state("failed").unwrap());

    // Verify parse_systemd_quiesced_state directly: only inactive/failed are true
    assert!(!parse_systemd_quiesced_state("active").unwrap());
    assert!(!parse_systemd_quiesced_state("activating").unwrap());
    assert!(!parse_systemd_quiesced_state("reloading").unwrap());
    assert!(!parse_systemd_quiesced_state("deactivating").unwrap());
    assert!(parse_systemd_quiesced_state("inactive").unwrap());
    assert!(parse_systemd_quiesced_state("failed").unwrap());

    let (root, _path, conn, _) = test_fixture();
    let opt_dir = root.join("opt/test-trans");
    std::fs::create_dir_all(&opt_dir).unwrap();
    let receipt_file = opt_dir.join(".af-version");
    std::fs::write(&receipt_file, b"1.0.0\n").unwrap();

    let package = Package {
        name: "test-trans".into(),
        service_name: "trans-unit.service".into(),
        service_type: "systemd".into(),
        default_port: 8686,
        ..Default::default()
    };

    // Initially in transitional state: !quiescent() reports true because parse_systemd_quiesced_state treats activating as false
    let unit_state = Arc::new(std::sync::Mutex::new("activating".to_string()));
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    struct TransBackend {
        events: Arc<std::sync::Mutex<Vec<String>>>,
        unit_state: Arc<std::sync::Mutex<String>>,
    }

    impl LifecycleBackend for TransBackend {
        fn runtime_port(&self, _: &str) -> i32 {
            8686
        }
        fn available_port(&self, _: i32) -> bool {
            true
        }
        fn active<'a>(&'a self, unit: &'a str) -> BoxFuture<'a, Result<bool>> {
            let st = self.unit_state.lock().unwrap().clone();
            let is_act = parse_systemd_active_state(&st).unwrap();
            self.events
                .lock()
                .unwrap()
                .push(format!("active:{}:{}", unit, is_act));
            Box::pin(async move { Ok(is_act) })
        }
        fn quiescent<'a>(&'a self, unit: &'a str) -> BoxFuture<'a, Result<bool>> {
            let st = self.unit_state.lock().unwrap().clone();
            let is_q = parse_systemd_quiesced_state(&st).unwrap();
            self.events
                .lock()
                .unwrap()
                .push(format!("quiescent:{}:{}", unit, is_q));
            Box::pin(async move { Ok(is_q) })
        }
        fn control<'a>(
            &'a self,
            unit: &'a str,
            action: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<()>> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{}", action, unit));
            match action {
                "stop" => {
                    *self.unit_state.lock().unwrap() = "inactive".to_string();
                }
                "start" => {
                    *self.unit_state.lock().unwrap() = "active".to_string();
                }
                _ => {}
            }
            Box::pin(async { Ok(()) })
        }
        fn script<'a>(
            &'a self,
            _: &'a PackageRunnerRequest,
            _: &'a mpsc::Sender<String>,
        ) -> BoxFuture<'a, Result<()>> {
            self.events.lock().unwrap().push("script".to_string());
            Box::pin(async { anyhow::bail!("script failed deliberately") })
        }
    }

    let backend = TransBackend {
        events: events.clone(),
        unit_state: unit_state.clone(),
    };

    let req = PackageRunnerRequest {
        package_id: "test-trans".into(),
        action: "update".into(),
        script_name: "updatepackage-test-trans".into(),
        app_port: 8686,
        expected_target_version: Some("2.0.0".into()),
        ..Default::default()
    };

    let mut op =
        CoordinatedOperation::admit(conn, req, package, vec!["trans-unit.service".into()]).unwrap();

    let (sender, _receiver) = mpsc::channel(32);
    let receipt = op.execute(&backend, &sender).await.unwrap();
    assert_eq!(receipt.status, "failed");

    let recorded = events.lock().unwrap().clone();

    // 1. Pre-operation stopped trans-unit.service because !backend.quiescent returned true for "activating"
    let script_pos = recorded
        .iter()
        .position(|e| e == "script")
        .expect("Script must run");
    assert!(recorded[..script_pos].contains(&"stop:trans-unit.service".to_string()));

    // 2. Rollback restarts trans-unit.service because it was included in stopped
    assert!(recorded[script_pos..].contains(&"start:trans-unit.service".to_string()));
    assert_eq!(*unit_state.lock().unwrap(), "active");

    let _ = std::fs::remove_dir_all(root);
}
