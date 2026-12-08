
#[tokio::test]
async fn catalog_znc_generates_unique_non_static_credentials_and_persists_receipt() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let prev_user = env::var_os("MASTER_USER");
    let prev_pass = env::var_os("MASTER_PASS");
    let prev_af_user = env::var_os("AETHERFLOW_MASTER_USER");
    let prev_af_pass = env::var_os("AETHERFLOW_MASTER_PASS");
    let prev_creds_file = env::var_os("AETHERFLOW_MASTER_CREDS_FILE");
    env::remove_var("MASTER_USER");
    env::remove_var("MASTER_PASS");
    env::remove_var("AETHERFLOW_MASTER_USER");
    env::remove_var("AETHERFLOW_MASTER_PASS");
    env::remove_var("AETHERFLOW_MASTER_CREDS_FILE");

    let recipe = get_declarative_recipe("znc").unwrap();

    let root_a = create_isolated_test_dir("znc-sol06-a");
    let exec_a = DeclarativePackageExecutor::with_runner(
        PackageExecutionEnv::isolated(&root_a),
        MockCommandRunner::default(),
    );
    exec_a
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let root_b = create_isolated_test_dir("znc-sol06-b");
    let exec_b = DeclarativePackageExecutor::with_runner(
        PackageExecutionEnv::isolated(&root_b),
        MockCommandRunner::default(),
    );
    exec_b
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let conf_a = fs::read_to_string(root_a.join("var/lib/znc/configs/znc.conf")).unwrap();
    let conf_b = fs::read_to_string(root_b.join("var/lib/znc/configs/znc.conf")).unwrap();
    assert!(!conf_a.contains("366c8101d4cb9e43447641a53ee50679428f58b9afb01f57eb50eec570eda0a2"));
    assert!(!conf_a.contains("aetherflow-bootstrap"));
    assert!(!conf_a.contains("aetherflowzncsalt123"));
    assert_ne!(
        conf_a, conf_b,
        "each fresh ZNC install must generate unique salt and password hash"
    );

    for root in [&root_a, &root_b] {
        assert!(!root
            .join("opt/AetherFlow/logs/znc_credentials.txt")
            .exists());
    }

    match prev_user {
        Some(v) => env::set_var("MASTER_USER", v),
        None => env::remove_var("MASTER_USER"),
    }
    match prev_pass {
        Some(v) => env::set_var("MASTER_PASS", v),
        None => env::remove_var("MASTER_PASS"),
    }
    match prev_af_user {
        Some(v) => env::set_var("AETHERFLOW_MASTER_USER", v),
        None => env::remove_var("AETHERFLOW_MASTER_USER"),
    }
    match prev_af_pass {
        Some(v) => env::set_var("AETHERFLOW_MASTER_PASS", v),
        None => env::remove_var("AETHERFLOW_MASTER_PASS"),
    }
    match prev_creds_file {
        Some(v) => env::set_var("AETHERFLOW_MASTER_CREDS_FILE", v),
        None => env::remove_var("AETHERFLOW_MASTER_CREDS_FILE"),
    }
    let _ = fs::remove_dir_all(root_a);
    let _ = fs::remove_dir_all(root_b);
}

#[tokio::test]
async fn rclone_retained_remove_then_explicit_purge_preserves_unrelated_and_rollback_keeps_retained(
) {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("rclone-retained-then-purge");
    let fixture = |logical: &str| root.join(logical.trim_start_matches('/'));

    let unrelated: [(&str, &[u8]); 7] = [
        ("/usr/bin/rclone", b"distro binary"),
        ("/usr/local/bin/rclone", b"operator binary"),
        ("/etc/rclone/custom.conf", b"[operator-custom]\n"),
        ("/etc/aetherflow/aetherflow.env", b"GLOBAL_SECRET=keep\n"),
        ("/mnt/remote/sentinel", b"operator mount data"),
        (
            "/usr/bin/rclone.af-backup.foreign/sentinel",
            b"unclaimed archive",
        ),
        (
            "/install/.sonarr.retained",
            b"package=sonarr\nstate=retained\nupdated_at=2026-11-22T00:00:00Z\n",
        ),
    ];
    for (logical, content) in unrelated {
        let p = fixture(logical);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    let recipe = get_declarative_recipe("rclone").unwrap();
    let runner = MockCommandRunner::default();
    let base_env = PackageExecutionEnv::isolated(&root);

    // 1. Install rclone -> writes .rclone.lock, no .rclone.retained
    DeclarativePackageExecutor::with_runner(base_env.clone(), runner.clone())
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert!(fixture("/install/.rclone.lock").is_file());
    assert!(!fixture("/install/.rclone.retained").exists());
    assert!(fixture("/etc/rclone/rclone.conf").is_file());
    assert!(fixture("/etc/rclone/rclone.env").is_file());
    assert!(fixture("/var/lib/rclone").is_dir());

    // 2. Ordinary retained remove (delete_data=false) removes .rclone.lock, writes .rclone.retained,
    //    and preserves managed config/state.
    DeclarativePackageExecutor::with_runner(base_env.clone(), runner.clone())
        .execute_recipe(
            &recipe,
            PackageAction::Remove,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert!(!fixture("/install/.rclone.lock").exists());
    assert!(fixture("/install/.rclone.retained").is_file());
    assert!(fixture("/etc/rclone/rclone.conf").is_file());
    assert!(fixture("/etc/rclone/rclone.env").is_file());
    assert!(fixture("/var/lib/rclone").is_dir());

    let retained_insp =
        crate::inspect_package_purge_state("rclone", Some("/install/.rclone.lock"), Some(&root))
            .unwrap();
    assert_eq!(
        retained_insp.eligibility,
        crate::PackagePurgeEligibility::RetainedProven
    );
    assert!(retained_insp.receipt_status.is_retained_only());

    // 3. A failed purge preserves .rclone.retained so the operator can retry safely.
    let mut failing_recipe = recipe.clone();
    failing_recipe
        .remove_steps
        .push(DeclarativeStep::AptUpdate {
            progress_pct: 99,
            description: "Inject purge failure before receipt commit".into(),
        });
    let mut purge_env = base_env.clone();
    purge_env.delete_data = true;
    let failing_runner = MockCommandRunner {
        fail_program: Some("apt-get".into()),
        ..Default::default()
    };
    let err = DeclarativePackageExecutor::with_runner(purge_env.clone(), failing_runner)
        .execute_recipe(
            &failing_recipe,
            PackageAction::Remove,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("apt-get"), "{err}");
    assert!(fixture("/install/.rclone.retained").is_file());

    // 4. Successful explicit purge removes .rclone.retained and managed data while preserving
    //    every unrelated file and other packages' retained receipts.
    DeclarativePackageExecutor::with_runner(purge_env, runner.clone())
        .execute_recipe(
            &recipe,
            PackageAction::Remove,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    for removed in [
        "/install/.rclone.lock",
        "/install/.rclone.retained",
        "/etc/rclone/rclone.conf",
        "/etc/rclone/rclone.env",
        "/var/lib/rclone",
        crate::package_executor::RCLONE_BIN,
        crate::package_executor::RCLONE_BIN_OWNER,
    ] {
        assert!(!fixture(removed).exists(), "{removed} should be purged");
    }
    for (logical, content) in unrelated {
        assert_eq!(
            fs::read(fixture(logical)).unwrap(),
            content,
            "unrelated path {logical} must be preserved"
        );
    }

    // 5. After purge, rclone is NotPresent even though unrelated files remain on disk.
    let after_purge =
        crate::inspect_package_purge_state("rclone", Some("/install/.rclone.lock"), Some(&root))
            .unwrap();
    assert_eq!(
        after_purge.eligibility,
        crate::PackagePurgeEligibility::NotPresent
    );
    assert!(!after_purge.allows_purge());

    // 6. Reinstalling after retained removal clears .rclone.retained.
    DeclarativePackageExecutor::with_runner(base_env.clone(), runner.clone())
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    DeclarativePackageExecutor::with_runner(base_env.clone(), runner.clone())
        .execute_recipe(
            &recipe,
            PackageAction::Remove,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert!(fixture("/install/.rclone.retained").is_file());
    DeclarativePackageExecutor::with_runner(base_env, runner)
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert!(fixture("/install/.rclone.lock").is_file());
    assert!(!fixture("/install/.rclone.retained").exists());

    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn rollback_service_state() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("rollback-service-state");
    let recipe = get_declarative_recipe("quassel").unwrap();
    let existing_unit = root.join("etc/systemd/system/quasselcore.service");
    fs::create_dir_all(existing_unit.parent().unwrap()).unwrap();
    let original_unit_body = "[Unit]\nDescription=Existing Active Quassel\n[Service]\nExecStart=/usr/bin/quasselcore --port=4242\n";
    fs::write(&existing_unit, original_unit_body).unwrap();

    // Fail on call 10 (`systemctl enable --now -- quasselcore.service`) after overwriting unit
    let runner = MockCommandRunner {
        fail_on_call: Some(10),
        ..Default::default()
    };
    let executor = DeclarativePackageExecutor::with_runner(
        PackageExecutionEnv::isolated(&root),
        runner.clone(),
    );
    let err = executor
        .execute_recipe(
            &recipe,
            PackageAction::Update,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("systemctl"));
    assert_eq!(
        fs::read_to_string(&existing_unit).unwrap(),
        original_unit_body
    );

    let cmds = runner.recorded_commands();
    let fail_idx = cmds
        .iter()
        .position(|c| c.program == "systemctl" && c.args.contains(&"enable".to_string()))
        .expect("systemctl enable must have been attempted");
    let rollback_cmds = &cmds[fail_idx + 1..];
    assert!(
        rollback_cmds
            .iter()
            .any(|c| c.program == "systemctl" && c.args == vec!["daemon-reload".to_string()]),
        "rollback must run systemctl daemon-reload: {rollback_cmds:?}"
    );
    assert!(
        rollback_cmds.iter().any(|c| {
            c.program == "systemctl"
                && c.args == vec!["start".to_string(), "quasselcore.service".to_string()]
        }),
        "rollback must run systemctl start quasselcore.service: {rollback_cmds:?}"
    );

    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn af_aud_002_mergerfs_and_rclone_purge_preflight_and_mountpoint_guard() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("af-aud-002-fuse-preflight");

    let mut env_cfg = PackageExecutionEnv::isolated(&root);
    env_cfg.delete_data = true;
    let runner = MockCommandRunner::default();
    let executor = DeclarativePackageExecutor::with_runner(env_cfg.clone(), runner.clone());

    let mergerfs_recipe = get_declarative_recipe("mergerfs").unwrap();
    let unmount_idx = mergerfs_recipe
        .remove_steps
        .iter()
        .position(|s| matches!(
            s,
            DeclarativeStep::UnmountPaths {
                paths,
                only_if_delete_data: false,
                ..
            } if paths == &vec!["/mnt/unionfs".to_string(), "/mnt/mergerfs".to_string()]
        ))
        .expect("mergerfs uninstall must emit unconditional shell-free DeclarativeStep::UnmountPaths preflight");
    let remove_idx = mergerfs_recipe
        .remove_steps
        .iter()
        .position(|s| {
            matches!(
                s,
                DeclarativeStep::RemovePaths { paths, only_if_delete_data: true, .. }
                    if paths.iter().any(|p| p == "/var/lib/mergerfs")
            )
        })
        .expect("mergerfs DELETE_DATA=true uninstall must remove /var/lib/mergerfs");
    assert!(
        !mergerfs_recipe.remove_steps.iter().any(|s| matches!(
            s,
            DeclarativeStep::RemovePaths { paths, .. }
                if paths.iter().any(|p| p == "/mnt/unionfs" || p == "/mnt/mergerfs")
        )),
        "mergerfs DELETE_DATA=true uninstall must preserve /mnt/unionfs and /mnt/mergerfs"
    );
    assert!(
        unmount_idx < remove_idx,
        "mergerfs unmount preflight must run before RemovePaths"
    );

    let rclone_recipe = get_declarative_recipe("rclone").unwrap();
    let rclone_cmd_idx = rclone_recipe
        .remove_steps
        .iter()
        .position(|s| matches!(
            s,
            DeclarativeStep::UnmountPaths {
                paths,
                only_if_delete_data: true,
                ..
            } if paths == &vec!["/mnt/remote".to_string()]
        ))
        .expect("rclone DELETE_DATA=true uninstall must emit shell-free DeclarativeStep::UnmountPaths preflight");
    let rclone_remove_idx = rclone_recipe
        .remove_steps
        .iter()
        .position(|s| matches!(s, DeclarativeStep::RemoveRcloneFiles { .. }))
        .expect("rclone DELETE_DATA=true uninstall must remove AetherFlow files");
    assert!(rclone_cmd_idx < rclone_remove_idx);

    // The mock command leaves /proc/mounts unchanged, simulating an active mount.
    fs::create_dir_all(root.join("mnt/remote")).unwrap();
    fs::write(root.join("mnt/remote/sentinel.txt"), b"keep").unwrap();
    fs::create_dir_all(root.join("proc")).unwrap();
    fs::write(
        root.join("proc/mounts"),
        "rclone:remote /mnt/remote fuse.rclone rw,nosuid,nodev 0 0\n",
    )
    .unwrap();

    let err = executor
        .execute_recipe(
            &rclone_recipe,
            PackageAction::Remove,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("active mountpoint"),
        "expected purge preflight to refuse an active mountpoint, got: {err}"
    );
    assert!(
        root.join("mnt/remote/sentinel.txt").is_file(),
        "sentinel file inside mounted /mnt/remote must not be deleted"
    );

    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn af_aud_003_and_004_rclone_password_and_znc_multi_listener_and_version() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("af-aud-003-004-rclone-znc");

    // 1. ZNC Version = major.minor and preserving secondary <Listener> ports
    let znc_recipe = get_declarative_recipe("znc").unwrap();
    let mut znc_env = PackageExecutionEnv::isolated(&root);
    znc_env.app_port = 6501;
    let znc_runner = MockCommandRunner {
        dpkg_version_stdout: Some("1.9.1-2build1\n".to_string()),
        ..Default::default()
    };
    let znc_exec = DeclarativePackageExecutor::with_runner(znc_env.clone(), znc_runner.clone());
    znc_exec
        .execute_recipe(
            &znc_recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let znc_conf_path = root.join("var/lib/znc/configs/znc.conf");
    let initial_conf = fs::read_to_string(&znc_conf_path).unwrap();
    assert!(
        initial_conf.contains("Version = 1.9\n"),
        "expected znc.conf Version = 1.9 (major.minor), got: {initial_conf}"
    );

    // Append a secondary <Listener> block on port 6697
    let multi_listener_conf = format!(
        "{}\n<Listener listener1>\n    Port = 6697\n    IPv4 = true\n    SSL = true\n</Listener>\n",
        initial_conf
    );
    fs::write(&znc_conf_path, &multi_listener_conf).unwrap();

    znc_env.app_port = 16501;
    let znc_update = DeclarativePackageExecutor::with_runner(znc_env, znc_runner);
    znc_update
        .execute_recipe(
            &znc_recipe,
            PackageAction::Update,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let updated_conf = fs::read_to_string(&znc_conf_path).unwrap();
    assert!(
        updated_conf.contains("Port = 16501"),
        "primary listener port must update to 16501: {updated_conf}"
    );
    assert!(
        updated_conf.contains("Port = 6697"),
        "secondary listener port 6697 must be preserved: {updated_conf}"
    );

    // 2. Rclone preserved rclone.env updates RCLONE_RC_PASS when password is explicitly provided on reinstall
    let rclone_recipe = get_declarative_recipe("rclone").unwrap();
    let mut rclone_env = PackageExecutionEnv::isolated(&root);
    let rclone_exec =
        DeclarativePackageExecutor::with_runner(rclone_env.clone(), MockCommandRunner::default());
    rclone_exec
        .execute_recipe(
            &rclone_recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let rclone_env_path = root.join("etc/rclone/rclone.env");
    fs::write(
        &rclone_env_path,
        "RCLONE_RC_USER=\"custom-op\"\nRCLONE_RC_PASS=\"old-pass\"\n",
    )
    .unwrap();

    rclone_env.password = Some("NewExplicitPass2026!".to_string());
    let rclone_reinstall =
        DeclarativePackageExecutor::with_runner(rclone_env, MockCommandRunner::default());
    rclone_reinstall
        .execute_recipe(
            &rclone_recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let updated_rclone_env = fs::read_to_string(&rclone_env_path).unwrap();
    assert!(
        updated_rclone_env.contains("RCLONE_RC_USER=\"custom-op\""),
        "custom RCLONE_RC_USER must be preserved: {updated_rclone_env}"
    );
    assert!(
        updated_rclone_env.contains("RCLONE_RC_PASS=\"NewExplicitPass2026!\""),
        "RCLONE_RC_PASS must update when explicit password is supplied: {updated_rclone_env}"
    );

    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn afm03_native_rclone_honors_keep_existing_secrets() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let prev_pass = env::var_os("AF_PASS");
    env::set_var("AF_PASS", "ambient-runner-master-secret");

    let root = create_isolated_test_dir("afm03-rclone-keep-secrets");
    let rclone_env_path = root.join("etc/rclone/rclone.env");
    fs::create_dir_all(rclone_env_path.parent().unwrap()).unwrap();
    fs::write(
        &rclone_env_path,
        "RCLONE_RC_USER=\"operator\"\nRCLONE_RC_PASS=\"operator-retained-secret\"\n",
    )
    .unwrap();

    let rclone_recipe = get_declarative_recipe("rclone").unwrap();
    let mut env_cfg = PackageExecutionEnv::isolated(&root);
    env_cfg.keep_existing_secrets = true;
    let executor = DeclarativePackageExecutor::with_runner(env_cfg, MockCommandRunner::default());
    executor
        .execute_recipe(
            &rclone_recipe,
            PackageAction::Update,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

    let preserved = fs::read_to_string(&rclone_env_path).unwrap();
    assert!(
        preserved.contains("RCLONE_RC_PASS=\"operator-retained-secret\""),
        "expected RCLONE_RC_PASS=operator-retained-secret to be preserved when keep_existing_secrets=true, got: {preserved}"
    );
    assert!(
        !preserved.contains("ambient-runner-master-secret"),
        "ambient AF_PASS must never overwrite RCLONE_RC_PASS when keep_existing_secrets=true: {preserved}"
    );

    match prev_pass {
        Some(v) => env::set_var("AF_PASS", v),
        None => env::remove_var("AF_PASS"),
    }
    let _ = fs::remove_dir_all(root);
}

