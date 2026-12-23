use super::*;

#[tokio::test]
async fn test_rclone_remove_uses_shell_free_unmount_gated_on_delete_data() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let recipe = get_declarative_recipe("rclone").unwrap();

    let unmount_step = recipe
        .remove_steps
        .iter()
        .find(|s| {
            matches!(
                s,
                DeclarativeStep::UnmountPaths {
                    paths,
                    only_if_delete_data: true,
                    ..
                } if paths == &vec!["/mnt/remote".to_string()]
            )
        })
        .expect("rclone remove_steps must include UnmountPaths with only_if_delete_data: true");

    // 1. With DELETE_DATA=false, UnmountPaths skips unmounting even if /mnt/remote is mounted.
    {
        let root = create_isolated_test_dir("rclone-unmount-skip-keep-data");
        fs::create_dir_all(root.join("mnt/remote")).unwrap();
        fs::create_dir_all(root.join("proc")).unwrap();
        fs::write(
            root.join("proc/mounts"),
            "remote: /mnt/remote fuse.rclone rw,nosuid,nodev 0 0\n",
        )
        .unwrap();
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.delete_data = false;
        let runner = MockCommandRunner::default();
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner.clone());
        let out = executor
            .run_single_step(
                &recipe,
                unmount_step,
                &mut HashMap::new(),
                &mut RollbackJournal::new(None),
                &CancellationToken::new(),
            )
            .await
            .expect("UnmountPaths with only_if_delete_data=true must skip when DELETE_DATA=false");
        assert!(out.contains("skipped unmount"));
        assert!(
            runner.recorded_commands().is_empty(),
            "no unmount command may run when DELETE_DATA=false"
        );
        let _ = fs::remove_dir_all(&root);
    }

    // 2. With DELETE_DATA=true and an active mountpoint that stays mounted, fail closed using
    //    shell-free fusermount -u and umount (never /bin/sh or umount -l).
    {
        let root = create_isolated_test_dir("rclone-unmount-fail-closed-purge");
        fs::create_dir_all(root.join("mnt/remote")).unwrap();
        fs::create_dir_all(root.join("proc")).unwrap();
        fs::write(
            root.join("proc/mounts"),
            "remote: /mnt/remote fuse.rclone rw,nosuid,nodev 0 0\n",
        )
        .unwrap();
        let mut env_cfg = PackageExecutionEnv::isolated(&root);
        env_cfg.delete_data = true;
        let runner = MockCommandRunner {
            fail_program: Some("fusermount".to_string()),
            ..Default::default()
        };
        let executor = DeclarativePackageExecutor::with_runner(env_cfg, runner.clone());
        let err = executor
            .run_single_step(
                &recipe,
                unmount_step,
                &mut HashMap::new(),
                &mut RollbackJournal::new(None),
                &CancellationToken::new(),
            )
            .await
            .expect_err("rclone purge must fail closed when /mnt/remote remains mounted");
        assert!(err.to_string().contains("/mnt/remote"));
        let cmds = runner.recorded_commands();
        assert!(
            cmds.iter().any(|cmd| cmd.program == "fusermount"
                && cmd.args == vec!["-u".to_string(), "/mnt/remote".to_string()]),
            "expected fusermount -u /mnt/remote in {cmds:?}"
        );
        assert!(
            cmds.iter()
                .any(|cmd| cmd.program == "umount" && cmd.args == vec!["/mnt/remote".to_string()]),
            "expected non-lazy umount /mnt/remote in {cmds:?}"
        );
        assert!(
            !cmds.iter().any(|cmd| cmd.program == "/bin/sh"
                || cmd.program == "sh"
                || cmd.args.iter().any(|a| a == "-l" || a == "-uz")),
            "rclone unmount must never shell out or perform lazy unmount: {cmds:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}

#[tokio::test]
async fn test_rclone_readiness_rejects_exposed_core_version_as_auth_bypass() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;

    // Server where /metrics properly requires auth (returns 401 unauthenticated, 200 authenticated),
    // but /core/version returns 200 WITHOUT authentication (exposed RC endpoint).
    let server = start_local_http_server(|method, path, auth| {
        let expected_auth = "Basic YWRtaW46bXlzZWNyZXQ=";
        if path == "/metrics" && method == "GET" {
            if auth != Some(expected_auth) {
                return (401, "text/plain", "Unauthorized\n".to_string());
            }
            return (
                200,
                "text/plain",
                "# HELP rclone_version_info\n".to_string(),
            );
        }
        if path == "/core/version" && method == "POST" {
            // Exposure: returns 200 even unauthenticated!
            return (
                200,
                "application/json",
                "{\"version\":\"1.75.2\"}\n".to_string(),
            );
        }
        (404, "text/plain", "Not Found\n".to_string())
    })
    .await;

    let root = create_isolated_test_dir("rclone-exposed-core-version");
    let env_cfg = PackageExecutionEnv::isolated(&root);
    let env_file = root.join("etc/rclone/rclone.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    fs::write(
        &env_file,
        "RCLONE_RC_USER=\"admin\"\nRCLONE_RC_PASS=\"mysecret\"\n",
    )
    .unwrap();

    let executor = DeclarativePackageExecutor::new(env_cfg);
    let recipe = get_declarative_recipe("rclone").unwrap();
    let mut vars = HashMap::new();
    vars.insert("APP_PORT".to_string(), server.port.to_string());
    let step = DeclarativeStep::WaitForHttpReady {
        path: "/metrics".to_string(),
        progress_pct: 98,
        description: "Verifying exposed core version rejection".to_string(),
    };

    let res = executor
        .run_single_step(
            &recipe,
            &step,
            &mut vars,
            &mut RollbackJournal::new(None),
            &CancellationToken::new(),
        )
        .await;
    assert!(res.is_err(), "exposed /core/version returning 200 unauthenticated must be rejected as an authentication bypass: {:?}", res);
    let _ = fs::remove_dir_all(&root);
}
