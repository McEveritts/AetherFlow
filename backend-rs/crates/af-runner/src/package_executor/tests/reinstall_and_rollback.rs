use super::*;

#[tokio::test]
async fn test_afmp002_native_failed_update_stops_service_restores_state_downgrades_pkg_and_enforces_receipt_honesty(
) {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;

    #[derive(Clone)]
    struct UpdateRollbackRunner {
        recorded: Arc<StdMutex<Vec<RecordedCommand>>>,
        state_dir: PathBuf,
        fail_stop: bool,
        fail_downgrade: bool,
    }

    impl CommandRunner for UpdateRollbackRunner {
        fn run_command<'a>(
            &'a self,
            program: &'a str,
            args: &'a [String],
            env_vars: &'a [(String, String)],
            cancel: &'a CancellationToken,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<CommandOutput, PackageExecutorError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(PackageExecutorError::Cancelled(program.to_string()));
                }
                self.recorded.lock().unwrap().push(RecordedCommand {
                    program: program.to_string(),
                    args: args.to_vec(),
                    env: env_vars.to_vec(),
                });

                // Simulate service restart migrating the application database to schema-v2
                if program == "systemctl" && args.first().map(String::as_str) == Some("restart") {
                    let _ = fs::write(
                        self.state_dir.join("index-v0.14.0.db"),
                        b"schema-v2-migrated",
                    );
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }

                // Simulate WaitForHttpReady failing after service restart
                if program == "curl" {
                    return Ok(CommandOutput {
                        exit_code: 7,
                        stdout: String::new(),
                        stderr: "curl: (7) Failed to connect".to_string(),
                    });
                }

                if program == "systemctl" && args.first().map(String::as_str) == Some("stop") {
                    if self.fail_stop {
                        return Ok(CommandOutput {
                            exit_code: 1,
                            stdout: String::new(),
                            stderr: "Failed to stop znc.service".to_string(),
                        });
                    }
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }

                if program == "systemctl" && args.first().map(String::as_str) == Some("is-active") {
                    // During forward step (`--quiet`), return 0 (active); during rollback quiescence check (no `--quiet`), return 3 (inactive) unless fail_stop
                    let is_quiet = args.iter().any(|a| a == "--quiet");
                    if is_quiet || self.fail_stop {
                        return Ok(CommandOutput {
                            exit_code: 0,
                            stdout: "active\n".to_string(),
                            stderr: String::new(),
                        });
                    }
                    return Ok(CommandOutput {
                        exit_code: 3,
                        stdout: "inactive\n".to_string(),
                        stderr: String::new(),
                    });
                }

                if program == "apt-get" && args.iter().any(|a| a == "--allow-downgrades") {
                    if self.fail_downgrade {
                        return Ok(CommandOutput {
                            exit_code: 100,
                            stdout: String::new(),
                            stderr: "E: Version '1.0.0' for 'znc' was not found".to_string(),
                        });
                    }
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout: "downgraded znc to 1.0.0\n".to_string(),
                        stderr: String::new(),
                    });
                }

                if program == "dpkg-query" {
                    let wants_status = args.iter().any(|a| a.contains("db:Status-Status"));
                    let stdout = if wants_status {
                        "installed 2.0.0\n".to_string()
                    } else {
                        "2.0.0\n".to_string()
                    };
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout,
                        stderr: String::new(),
                    });
                }

                Ok(CommandOutput {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
        }
    }

    let _http_ready_guard = EnvVarGuard::new(&[
        ("AETHERFLOW_HTTP_READY_MAX_ATTEMPTS", Some("2")),
        ("AETHERFLOW_HTTP_READY_RETRY_DELAY_MS", Some("5")),
    ]);

    let recipe = get_declarative_recipe("znc").unwrap();

    // Case 1: Full clean rollback (stop succeeds, state restore succeeds, package downgrade succeeds -> receipt restored to 1.0.0)
    {
        let root = create_isolated_test_dir("afmp002-clean-rollback");
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.app_port = 18384;

        let state_dir = root.join("var/lib/znc");
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(state_dir.join(".af-version"), "1.0.0\n").unwrap();
        fs::write(state_dir.join("index-v0.14.0.db"), b"schema-v1-original").unwrap();
        let lock_path = root.join("install/.znc.lock");
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        fs::write(&lock_path, "package=znc\nversion=1.0.0\n").unwrap();
        let unit_path = root.join("etc/systemd/system/znc.service");
        fs::create_dir_all(unit_path.parent().unwrap()).unwrap();
        fs::write(
            &unit_path,
            "[Unit]\nDescription=ZNC\n[Service]\nExecStart=/usr/bin/znc\n",
        )
        .unwrap();

        let recorded = Arc::new(StdMutex::new(Vec::new()));
        let runner = UpdateRollbackRunner {
            recorded: recorded.clone(),
            state_dir: state_dir.clone(),
            fail_stop: false,
            fail_downgrade: false,
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner);
        let err = executor
            .execute_recipe(
                &recipe,
                PackageAction::Update,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .expect_err("update must fail when WaitForHttpReady fails");
        assert!(!err.to_string().contains("incomplete rollback/recovery"));

        // Verify service was stopped before state restoration, state was restored to schema-v1, package was downgraded, and .af-version is 1.0.0
        assert_eq!(
            fs::read(state_dir.join("index-v0.14.0.db")).unwrap(),
            b"schema-v1-original"
        );
        assert_eq!(
            fs::read_to_string(state_dir.join(".af-version"))
                .unwrap()
                .trim(),
            "1.0.0"
        );
        let cmds = recorded.lock().unwrap().clone();
        let stop_pos = cmds
            .iter()
            .position(|c| c.program == "systemctl" && c.args == vec!["stop", "--", "znc.service"])
            .expect("rollback must stop znc.service");
        let downgrade_pos = cmds
            .iter()
            .position(|c| {
                c.program == "apt-get"
                    && c.args.contains(&"--allow-downgrades".to_string())
                    && c.args.contains(&"znc=1.0.0".to_string())
            })
            .expect("rollback must downgrade znc to 1.0.0");
        assert!(stop_pos < downgrade_pos);

        let _ = fs::remove_dir_all(&root);
    }

    // Case 2: Package downgrade fails -> receipt honesty gate refuses to restore stale 1.0.0 .af-version receipt
    {
        let root = create_isolated_test_dir("afmp002-downgrade-fails");
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.app_port = 18384;

        let state_dir = root.join("var/lib/znc");
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(state_dir.join(".af-version"), "1.0.0\n").unwrap();
        fs::write(state_dir.join("index-v0.14.0.db"), b"schema-v1-original").unwrap();
        let lock_path = root.join("install/.znc.lock");
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        fs::write(&lock_path, "package=znc\nversion=1.0.0\n").unwrap();
        let unit_path = root.join("etc/systemd/system/znc.service");
        fs::create_dir_all(unit_path.parent().unwrap()).unwrap();
        fs::write(
            &unit_path,
            "[Unit]\nDescription=ZNC\n[Service]\nExecStart=/usr/bin/znc\n",
        )
        .unwrap();

        let recorded = Arc::new(StdMutex::new(Vec::new()));
        let runner = UpdateRollbackRunner {
            recorded,
            state_dir: state_dir.clone(),
            fail_stop: false,
            fail_downgrade: true,
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner);
        let err = executor
            .execute_recipe(
                &recipe,
                PackageAction::Update,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .expect_err("update must fail with incomplete rollback error when downgrade fails");
        assert!(
            err.to_string().contains("incomplete rollback/recovery"),
            "expected incomplete rollback error, got: {err}"
        );

        // Receipt honesty rule: since binary downgrade to 1.0.0 failed, .af-version must NOT claim 1.0.0!
        assert_eq!(
                fs::read_to_string(state_dir.join(".af-version")).unwrap().trim(),
                "2.0.0",
                "receipt honesty gate must not restore stale 1.0.0 receipt when binary downgrade failed"
            );

        let _ = fs::remove_dir_all(&root);
    }

    // Case 3: Service stop fails -> refuses to overwrite live mutable state directory and refuses to restore stale .af-version
    {
        let root = create_isolated_test_dir("afmp002-stop-fails");
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.app_port = 18384;

        let state_dir = root.join("var/lib/znc");
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(state_dir.join(".af-version"), "1.0.0\n").unwrap();
        fs::write(state_dir.join("index-v0.14.0.db"), b"schema-v1-original").unwrap();
        let lock_path = root.join("install/.znc.lock");
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        fs::write(&lock_path, "package=znc\nversion=1.0.0\n").unwrap();
        let unit_path = root.join("etc/systemd/system/znc.service");
        fs::create_dir_all(unit_path.parent().unwrap()).unwrap();
        fs::write(
            &unit_path,
            "[Unit]\nDescription=ZNC\n[Service]\nExecStart=/usr/bin/znc\n",
        )
        .unwrap();

        let recorded = Arc::new(StdMutex::new(Vec::new()));
        let runner = UpdateRollbackRunner {
            recorded,
            state_dir: state_dir.clone(),
            fail_stop: true,
            fail_downgrade: false,
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner);
        let err = executor
            .execute_recipe(
                &recipe,
                PackageAction::Update,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .expect_err("update must fail with incomplete rollback error when service stop fails");
        assert!(
            err.to_string().contains("incomplete rollback/recovery"),
            "expected incomplete rollback error, got: {err}"
        );

        // Live mutable state directory must not be overwritten while service is still active, and recovery backup is preserved
        assert_eq!(
            fs::read(state_dir.join("index-v0.14.0.db")).unwrap(),
            b"schema-v2-migrated"
        );
        assert_eq!(
            fs::read_to_string(state_dir.join(".af-version"))
                .unwrap()
                .trim(),
            "2.0.0"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
