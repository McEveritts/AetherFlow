use super::*;

#[tokio::test]
async fn test_pc04_cumulative_snapshot_ceiling_rejects_before_copy_across_multiple_state_dirs() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("pc04-cumulative-ceiling");

    let var_lib_znc = root.join("var/lib/znc");
    let etc_znc = root.join("etc/znc");
    fs::create_dir_all(&var_lib_znc).unwrap();
    fs::create_dir_all(&etc_znc).unwrap();

    // Seed prior app data alongside two sparse files that individually fit under 2 GiB
    // but cumulatively exceed the default 2 GiB ceiling.
    fs::write(var_lib_znc.join("znc.conf"), b"<prior-data/>").unwrap();
    fs::File::create(var_lib_znc.join("index-a.db"))
        .unwrap()
        .set_len(1100 * 1024 * 1024)
        .unwrap();
    fs::File::create(etc_znc.join("index-b.db"))
        .unwrap()
        .set_len(1100 * 1024 * 1024)
        .unwrap();

    let mut journal = RollbackJournal::new(Some(root.clone()));
    let err = journal
        .stage_directory_snapshots_with_cancel(&[var_lib_znc.clone(), etc_znc.clone()], None)
        .unwrap_err();
    assert!(
        matches!(&err, PackageExecutorError::ExecutionError(msg) if msg.contains("2147483648-byte copy ceiling")),
        "unexpected error: {err:?}"
    );
    assert!(journal.dir_snapshots.is_empty());

    // Ensure preflight rejected before copying either directory (no .bak-af-state.* created).
    for parent in [root.join("var/lib"), root.join("etc")] {
        let has_backup = fs::read_dir(&parent)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".bak-af-state."));
        assert!(
            !has_backup,
            "must not create backup directory in {}",
            parent.display()
        );
    }

    // End-to-end declarative executor path must reject before mutating prior app data.
    let env_cfg = PackageExecutionEnv::isolated(&root);
    let executor = DeclarativePackageExecutor::with_runner(env_cfg, MockCommandRunner::default());
    let recipe = get_declarative_recipe("znc").unwrap();
    let exec_err = executor
        .execute_recipe(
            &recipe,
            PackageAction::Update,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&exec_err, PackageExecutorError::ExecutionError(msg) if msg.contains("2147483648-byte copy ceiling")),
        "unexpected executor error: {exec_err:?}"
    );
    assert_eq!(
        fs::read(var_lib_znc.join("znc.conf")).unwrap(),
        b"<prior-data/>"
    );

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn test_pc04_incremental_snapshot_admission_free_space_and_budget() {
    if run_in_isolated_subprocess(
        "package_executor::tests::snapshot_and_policy::test_pc04_incremental_snapshot_admission_free_space_and_budget",
        "AF_PC04_INCREMENTAL_SNAPSHOT_TEST_CHILD",
    ) {
        return;
    }
    let root = create_isolated_test_dir("pc04-incremental-admission");
    let dir_a = root.join("var/lib/app-a");
    let dir_b = root.join("var/lib/app-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::write(dir_a.join("a.bin"), vec![b'A'; 600]).unwrap();
    fs::write(dir_b.join("b.bin"), vec![b'B'; 600]).unwrap();

    {
        let _env = EnvVarGuard::new(&[
            ("AETHERFLOW_MAX_SNAPSHOT_BYTES", Some("1024")),
            ("AETHERFLOW_TEST_FORCE_DISK_FULL", None),
        ]);
        let mut journal = RollbackJournal::new(Some(root.clone()));
        journal.stage_directory_snapshot(&dir_a).unwrap();
        let err = journal.stage_directory_snapshot(&dir_b).unwrap_err();
        assert!(
            matches!(&err, PackageExecutorError::ExecutionError(msg) if msg.contains("1024-byte copy ceiling")),
            "expected cumulative ceiling failure, got: {err:?}"
        );
        assert_eq!(journal.dir_snapshots.len(), 1);
        journal.commit();
    }

    {
        let _env = EnvVarGuard::new(&[
            ("AETHERFLOW_MAX_SNAPSHOT_BYTES", None),
            ("AETHERFLOW_TEST_FORCE_DISK_FULL", Some("1")),
        ]);
        let mut journal = RollbackJournal::new(Some(root.clone()));
        let err = journal.stage_directory_snapshot(&dir_a).unwrap_err();
        assert!(
            matches!(&err, PackageExecutorError::ExecutionError(msg) if msg.contains("Insufficient disk space to snapshot")),
            "expected insufficient disk space failure, got: {err:?}"
        );
        assert!(journal.dir_snapshots.is_empty());
    }

    // Direct copy_dir_snapshot_recursive budget enforcement (TOCTOU growth guard).
    let dst = root.join("var/lib/app-a.copy");
    let mut tight_budget = SnapshotBudget::new(100);
    let copy_err =
        copy_dir_snapshot_recursive(&dir_a, &dst, Some(&root), Some(&mut tight_budget), None)
            .unwrap_err();
    assert!(
        matches!(&copy_err, PackageExecutorError::ExecutionError(msg) if msg.contains("exceeded the copy budget")),
        "expected budget failure, got: {copy_err:?}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
#[cfg(unix)]
async fn test_pc04_snapshot_retains_nofollow_cancellation_and_rollback_restore() {
    if run_in_isolated_subprocess(
        "package_executor::tests::snapshot_and_policy::test_pc04_snapshot_retains_nofollow_cancellation_and_rollback_restore",
        "AF_PC04_ROLLBACK_RESTORE_SNAPSHOT_TEST_CHILD",
    ) {
        return;
    }
    let root = create_isolated_test_dir("pc04-nofollow-cancel-rollback");

    // 1. No-follow policy rejects symlinks inside snapshotted dir and cleans up partial staging.
    let symlink_dir = root.join("var/lib/sym-app");
    fs::create_dir_all(&symlink_dir).unwrap();
    fs::write(symlink_dir.join("a.txt"), b"ok").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", symlink_dir.join("escape")).unwrap();

    let mut sym_journal = RollbackJournal::new(Some(root.clone()));
    let sym_err = sym_journal
        .stage_directory_snapshot(&symlink_dir)
        .unwrap_err();
    assert!(
        matches!(sym_err, PackageExecutorError::SecurityViolation(_)),
        "expected SecurityViolation for symlink entry, got: {sym_err:?}"
    );
    assert!(sym_journal.dir_snapshots.is_empty());

    // 2. Pre-cancelled token aborts before creating backups and preserves prior data.
    let app_dir = root.join("var/lib/clean-app");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(app_dir.join("state.db"), b"prior-app-data").unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut cancel_journal = RollbackJournal::new(Some(root.clone()));
    let cancel_err = cancel_journal
        .stage_directory_snapshots_with_cancel(
            std::slice::from_ref(&app_dir),
            Some((&cancelled, "clean-app")),
        )
        .unwrap_err();
    assert!(matches!(cancel_err, PackageExecutorError::Cancelled(_)));
    assert!(cancel_journal.dir_snapshots.is_empty());
    assert_eq!(
        fs::read(app_dir.join("state.db")).unwrap(),
        b"prior-app-data"
    );

    // 3. Rollback restore must succeed even if capture limit is later tightened.
    {
        let _env = EnvVarGuard::new(&[
            ("AETHERFLOW_MAX_SNAPSHOT_BYTES", Some("4096")),
            ("AETHERFLOW_TEST_FORCE_DISK_FULL", None),
        ]);
        let mut rb_journal = RollbackJournal::new(Some(root.clone()));
        rb_journal.stage_directory_snapshot(&app_dir).unwrap();
        fs::write(app_dir.join("state.db"), b"mutated-before-failure").unwrap();

        env::set_var("AETHERFLOW_MAX_SNAPSHOT_BYTES", "4");
        let _notes = rb_journal.rollback(&MockCommandRunner::default()).await;
        assert!(rb_journal.incomplete_rollback_error.is_none());
        assert_eq!(
            fs::read(app_dir.join("state.db")).unwrap(),
            b"prior-app-data"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn test_declarative_apt_exact_non_candidate_selection_and_rollback() {
    use std::collections::HashMap;

    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;

    #[derive(Clone)]
    struct StatefulAptRunner {
        recorded: Arc<StdMutex<Vec<RecordedCommand>>>,
        repo: HashMap<String, Vec<String>>,
        dpkg: Arc<StdMutex<HashMap<String, (String, String)>>>,
        override_install: Option<(String, String)>,
    }

    impl CommandRunner for StatefulAptRunner {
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

                if program == "id" {
                    return Ok(CommandOutput {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: "no such user".to_string(),
                    });
                }

                if program == "openssl" {
                    if let Some(pos) = args.iter().position(|a| a == "-out") {
                        if let Some(out_path) = args.get(pos + 1) {
                            fs::write(out_path, b"SYNTH-CERT\n").unwrap();
                        }
                    }
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }

                if program == "dpkg-query" {
                    let pkg = args.last().cloned().unwrap_or_default();
                    let dpkg = self.dpkg.lock().unwrap();
                    if let Some((status, ver)) = dpkg.get(&pkg) {
                        let wants_status = args.iter().any(|a| a.contains("db:Status-Status"));
                        let stdout = if wants_status {
                            format!("{status} {ver}\n")
                        } else {
                            format!("{ver}\n")
                        };
                        return Ok(CommandOutput {
                            exit_code: 0,
                            stdout,
                            stderr: String::new(),
                        });
                    }
                    return Ok(CommandOutput {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: format!("dpkg-query: no packages found matching {pkg}\n"),
                    });
                }

                if program == "apt-get" {
                    let is_remove = args.iter().any(|a| a == "remove");
                    let is_install = args.iter().any(|a| a == "install");
                    let allow_downgrades = args.iter().any(|a| a == "--allow-downgrades");
                    let mut dpkg = self.dpkg.lock().unwrap();
                    if is_remove {
                        for arg in args.iter().skip_while(|a| *a != "remove").skip(1) {
                            if !arg.starts_with('-') {
                                dpkg.remove(arg);
                            }
                        }
                        return Ok(CommandOutput {
                            exit_code: 0,
                            stdout: String::new(),
                            stderr: String::new(),
                        });
                    }
                    if is_install {
                        let mut skip_next = false;
                        let mut specs = Vec::new();
                        for arg in args.iter().skip_while(|a| *a != "install").skip(1) {
                            if skip_next {
                                skip_next = false;
                                continue;
                            }
                            if arg == "-o" {
                                skip_next = true;
                                continue;
                            }
                            if arg.starts_with('-') {
                                continue;
                            }
                            specs.push(arg.clone());
                        }
                        for spec in specs {
                            if let Some((pkg, ver)) = spec.split_once('=') {
                                let available = self
                                    .repo
                                    .get(pkg)
                                    .map(|vs| vs.iter().any(|v| v == ver))
                                    .unwrap_or(false);
                                if !available {
                                    return Ok(CommandOutput {
                                        exit_code: 100,
                                        stdout: String::new(),
                                        stderr: format!(
                                            "E: Version '{ver}' for '{pkg}' was not found\n"
                                        ),
                                    });
                                }
                                if let Some((ref st, ref ov)) = self.override_install {
                                    if pkg == "quassel-core" && !allow_downgrades {
                                        dpkg.insert(pkg.to_string(), (st.clone(), ov.clone()));
                                        continue;
                                    }
                                }
                                dpkg.insert(
                                    pkg.to_string(),
                                    ("installed".to_string(), ver.to_string()),
                                );
                            } else {
                                let chosen = self
                                    .repo
                                    .get(&spec)
                                    .and_then(|vs| vs.last())
                                    .cloned()
                                    .unwrap_or_else(|| "1.0-1".to_string());
                                dpkg.insert(spec, ("installed".to_string(), chosen));
                            }
                        }
                    }
                    return Ok(CommandOutput {
                        exit_code: 0,
                        stdout: String::new(),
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

    let mut repo = HashMap::new();
    repo.insert(
        "quassel-core".to_string(),
        vec![
            "1:0.13.1-1".to_string(),
            "1:0.14.0-1+deb12u1".to_string(),
            "1:0.14.0-2+deb12u1".to_string(),
        ],
    );
    repo.insert("openssl".to_string(), vec!["3.0.15-1~deb12u1".to_string()]);

    let recipe = get_declarative_recipe("quassel").unwrap();

    // 1. Non-candidate exact selection pins ONLY quassel-core, leaves openssl unpinned, writes full Debian version receipt
    {
        let root = create_isolated_test_dir("decl-apt-non-candidate");
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.expected_target_version = Some("1:0.14.0-1+deb12u1".to_string());
        let runner = StatefulAptRunner {
            recorded: Arc::new(StdMutex::new(Vec::new())),
            repo: repo.clone(),
            dpkg: Arc::new(StdMutex::new(HashMap::new())),
            override_install: None,
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner.clone());
        let outcome = executor
            .execute_recipe(
                &recipe,
                PackageAction::Install,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .expect("non-candidate exact APT install must succeed");

        assert_eq!(
            outcome.resolved_version.as_deref(),
            Some("1:0.14.0-1+deb12u1")
        );
        assert_eq!(
            fs::read_to_string(root.join("var/lib/quassel/.af-version"))
                .unwrap()
                .trim(),
            "1:0.14.0-1+deb12u1"
        );
        let cmds = runner.recorded.lock().unwrap().clone();
        assert!(cmds.iter().any(|c| c.program == "apt-get"
            && c.args
                .contains(&"quassel-core=1:0.14.0-1+deb12u1".to_string())));
        assert!(!cmds
            .iter()
            .any(|c| c.program == "apt-get" && c.args.iter().any(|a| a.starts_with("openssl="))));
        let _ = fs::remove_dir_all(&root);
    }

    // 2. Post-install version mismatch AND non-installed status reject BEFORE systemctl activation and roll back cleanly
    for (label, override_state) in [
        ("mismatch", ("installed", "1:0.14.0-2+deb12u1")),
        ("half-installed", ("half-installed", "1:0.14.0-1+deb12u1")),
    ] {
        let root = create_isolated_test_dir(&format!("decl-apt-rollback-{label}"));
        fs::create_dir_all(root.join("var/lib/quassel")).unwrap();
        fs::write(root.join("var/lib/quassel/.af-version"), "1:0.13.1-1\n").unwrap();
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.expected_target_version = Some("1:0.14.0-1+deb12u1".to_string());
        let mut initial_dpkg = HashMap::new();
        initial_dpkg.insert(
            "quassel-core".to_string(),
            ("installed".to_string(), "1:0.13.1-1".to_string()),
        );
        let dpkg_arc = Arc::new(StdMutex::new(initial_dpkg));
        let runner = StatefulAptRunner {
            recorded: Arc::new(StdMutex::new(Vec::new())),
            repo: repo.clone(),
            dpkg: dpkg_arc.clone(),
            override_install: Some((override_state.0.to_string(), override_state.1.to_string())),
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner.clone());
        let err = executor
            .execute_recipe(
                &recipe,
                PackageAction::Update,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .expect_err("mismatched or non-installed APT state must fail closed");
        assert!(
            err.to_string().contains("quassel-core"),
            "{label}: unexpected error: {err}"
        );
        let cmds = runner.recorded.lock().unwrap().clone();
        assert!(
            !cmds.iter().any(|c| c.program == "systemctl"
                && c.args.iter().any(|a| a == "restart" || a == "enable")),
            "{label}: service must not be activated before dpkg verification succeeds"
        );
        assert_eq!(
            dpkg_arc.lock().unwrap().get("quassel-core"),
            Some(&("installed".to_string(), "1:0.13.1-1".to_string())),
            "{label}: APT rollback must restore prior version 1:0.13.1-1"
        );
        assert_eq!(
            fs::read_to_string(root.join("var/lib/quassel/.af-version"))
                .unwrap()
                .trim(),
            "1:0.13.1-1"
        );
        let _ = fs::remove_dir_all(&root);
    }

    // 3. Epoch-aware ZNC config version extraction
    assert_eq!(format_znc_major_minor("1:1.9.1-2+deb13u1"), "1.9");
    assert_eq!(format_znc_major_minor("1.8.2-3.1+deb12u1"), "1.8");

    // 4. Policy validation parity for APT exact Debian versions
    assert!(validate_package_target_policy(
        "quassel",
        "apt",
        "quassel-core",
        "install",
        Some("1:0.14.0-1+deb12u1")
    )
    .is_ok());
    assert!(
        validate_package_target_policy("quassel", "apt", "quassel-core", "install", None).is_ok()
    );
    for bad in ["v1.2.3", "latest", "1.2.*", "1.2_3", "deadbeef"] {
        assert!(
            validate_package_target_policy("quassel", "apt", "quassel-core", "install", Some(bad))
                .is_err(),
            "APT policy must reject {bad:?}"
        );
    }
}
