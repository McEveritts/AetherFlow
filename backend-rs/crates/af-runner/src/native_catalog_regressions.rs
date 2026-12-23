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
