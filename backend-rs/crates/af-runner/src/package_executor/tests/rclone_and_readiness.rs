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
async fn test_rclone_authenticated_wait_for_http_ready_rcd_and_gui() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;

    let recipe = get_declarative_recipe("rclone").unwrap();

    // 1. Case 1 (rcd mode): /metrics returns 401 unauthenticated, 200 # HELP rclone_version_info with Basic Auth,
    // and /core/version returns 401 unauthenticated, 200 {"version":"1.65.0"} with Basic Auth -> passes
    {
        let server = start_local_http_server(|method, path, auth| {
                let expected_auth = "Basic YWRtaW46bXlzZWNyZXQ=";
                if path == "/metrics" {
                    if auth != Some(expected_auth) {
                        return (401, "text/plain", "Unauthorized\n".to_string());
                    }
                    return (
                        200,
                        "text/plain",
                        "# HELP rclone_version_info Rclone version\nrclone_version_info{version=\"v1.65.0\"} 1\n".to_string(),
                    );
                }
                if path == "/core/version" && method == "POST" {
                    if auth != Some(expected_auth) {
                        return (401, "application/json", "{\"error\":\"unauthorized\"}\n".to_string());
                    }
                    return (200, "application/json", "{\"version\":\"1.65.0\"}\n".to_string());
                }
                (404, "text/plain", "Not Found\n".to_string())
            }).await;

        // An existing unit can still select the legacy file while both copies are present.
        let root = create_isolated_test_dir("rclone-auth-rcd-live");
        let env_cfg = PackageExecutionEnv::isolated(&root);
        for (logical, content) in [
            (
                "etc/aetherflow/rclone.env",
                "RCLONE_USER=admin\nRCLONE_PASS=mysecret\n",
            ),
            (
                "etc/rclone/rclone.env",
                "RCLONE_RC_USER=other\nRCLONE_RC_PASS=other\n",
            ),
            (
                "etc/systemd/system/rclone.service",
                "[Service]\nEnvironmentFile=-/etc/aetherflow/rclone.env\n",
            ),
        ] {
            let path = root.join(logical);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        let executor = DeclarativePackageExecutor::new(env_cfg);
        let mut vars = HashMap::new();
        vars.insert("APP_PORT".to_string(), server.port.to_string());
        let step = DeclarativeStep::WaitForHttpReady {
            path: "/metrics".to_string(),
            progress_pct: 98,
            description: "Verifying Rclone RC HTTP listener".to_string(),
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
        assert!(
            res.is_ok(),
            "authenticated WaitForHttpReady for rclone rcd must succeed: {:?}",
            res
        );
        let _ = fs::remove_dir_all(&root);

        // 1b: Failure with wrong credentials (server returns 401)
        let root_wrong = create_isolated_test_dir("rclone-auth-wrong-live");
        let env_cfg_wrong = PackageExecutionEnv::isolated(&root_wrong);
        let env_file_wrong = root_wrong.join("etc/rclone/rclone.env");
        fs::create_dir_all(env_file_wrong.parent().unwrap()).unwrap();
        fs::write(
            &env_file_wrong,
            "RCLONE_RC_USER=\"wrong\"\nRCLONE_RC_PASS=\"wrongpass\"\n",
        )
        .unwrap();

        let executor_wrong = DeclarativePackageExecutor::new(env_cfg_wrong);
        let res_wrong = executor_wrong
            .run_single_step(
                &recipe,
                &step,
                &mut vars,
                &mut RollbackJournal::new(None),
                &CancellationToken::new(),
            )
            .await;
        assert!(
            res_wrong.is_err(),
            "wrong credentials WaitForHttpReady must fail on 401"
        );
        let _ = fs::remove_dir_all(&root_wrong);
    }

    // 2. Case 2 (unauthenticated /metrics exposure): /metrics returns 200 # HELP rclone_... WITHOUT credentials -> rejected (is_err())!
    {
        let server = start_local_http_server(|_method, path, _auth| {
                if path == "/metrics" {
                    return (
                        200,
                        "text/plain",
                        "# HELP rclone_version_info Rclone version\nrclone_version_info{version=\"v1.65.0\"} 1\n".to_string(),
                    );
                }
                (404, "text/plain", "Not Found\n".to_string())
            }).await;

        let root = create_isolated_test_dir("rclone-unauth-exposure-live");
        let env_cfg = PackageExecutionEnv::isolated(&root);
        let env_file = root.join("etc/rclone/rclone.env");
        fs::create_dir_all(env_file.parent().unwrap()).unwrap();
        fs::write(
            &env_file,
            "RCLONE_RC_USER=\"admin\"\nRCLONE_RC_PASS=\"mysecret\"\n",
        )
        .unwrap();

        let executor = DeclarativePackageExecutor::new(env_cfg);
        let mut vars = HashMap::new();
        vars.insert("APP_PORT".to_string(), server.port.to_string());
        let step = DeclarativeStep::WaitForHttpReady {
            path: "/metrics".to_string(),
            progress_pct: 98,
            description: "Verifying Rclone unauthenticated metrics rejection".to_string(),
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
        assert!(
            res.is_err(),
            "unauthenticated /metrics exposure must be rejected with Err: {:?}",
            res
        );
        let _ = fs::remove_dir_all(&root);
    }

    // 3. Case 3 (rcd with /metrics returning 405 Method Not Allowed or 404):
    // Supplies FULL set of variables created by the real recipe:
    // APP_PORT, RCLONE_API_PORT = APP_PORT + 1, RCLONE_WEB_MODE = "rcd", RCLONE_MODE = "rcd".
    // Also writes an active rclone.service unit without --api-addr.
    // Verifies single-port rcd readiness stays in single-port mode, rejects 405 on /metrics,
    // and succeeds when /metrics + /core/version (or /rc/noopauth) behave as a valid single-port rcd listener.
    {
        let server = start_local_http_server(|method, path, auth| {
            let expected_auth = "Basic YWRtaW46bXlzZWNyZXQ=";
            if path == "/metrics" {
                if auth != Some(expected_auth) {
                    return (401, "text/plain", "Unauthorized\n".to_string());
                }
                return (405, "text/plain", "405 Method Not Allowed\n".to_string());
            }
            if (path == "/core/version" || path == "/rc/noopauth") && method == "POST" {
                if auth != Some(expected_auth) {
                    return (
                        401,
                        "application/json",
                        "{\"error\":\"unauthorized\"}\n".to_string(),
                    );
                }
                return (
                    200,
                    "application/json",
                    "{\"version\":\"1.75.2\"}\n".to_string(),
                );
            }
            (404, "text/plain", "Not Found\n".to_string())
        })
        .await;

        let root = create_isolated_test_dir("rclone-auth-405-live");
        let env_cfg = PackageExecutionEnv::isolated(&root);
        let env_file = root.join("etc/rclone/rclone.env");
        fs::create_dir_all(env_file.parent().unwrap()).unwrap();
        fs::write(
            &env_file,
            "RCLONE_RC_USER=\"admin\"\nRCLONE_RC_PASS=\"mysecret\"\n",
        )
        .unwrap();

        // Write active rclone.service unit without --api-addr (pure single-port rcd)
        let svc_file = root.join("etc/systemd/system/rclone.service");
        fs::create_dir_all(svc_file.parent().unwrap()).unwrap();
        fs::write(
                &svc_file,
                format!(
                    "[Unit]\nDescription=Rclone RC Web GUI Service\n[Service]\nExecStart=/usr/bin/rclone rcd --rc-web-gui --rc-addr=127.0.0.1:{}\n",
                    server.port
                ),
            ).unwrap();

        let executor = DeclarativePackageExecutor::new(env_cfg.clone());
        let mut vars = HashMap::new();
        vars.insert("APP_PORT".to_string(), server.port.to_string());
        // Supply RCLONE_API_PORT = APP_PORT + 1 as populated by recipe generator
        vars.insert("RCLONE_API_PORT".to_string(), (server.port + 1).to_string());
        vars.insert("RCLONE_WEB_MODE".to_string(), "rcd".to_string());
        vars.insert("RCLONE_MODE".to_string(), "rcd".to_string());

        // Assert that detect_rclone_separate_api_port stays None (single-port mode)
        let sep_port = detect_rclone_separate_api_port(&env_cfg, &vars, server.port);
        assert_eq!(
                sep_port, None,
                "single-port rcd unit without --api-addr must not detect separate api port even when RCLONE_API_PORT is present"
            );

        let step = DeclarativeStep::WaitForHttpReady {
            path: "/metrics".to_string(),
            progress_pct: 98,
            description: "Verifying Rclone 405 rejection on /metrics in single-port rcd mode"
                .to_string(),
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
        assert!(
            res.is_err(),
            "single-port rcd with 405 on /metrics must NOT be accepted: {:?}",
            res
        );
        let _ = fs::remove_dir_all(&root);
    }

    // 4. Case 4 (Split-port rclone gui mode, matching real Rclone 1.75.2 gui):
    // GUI listener on APP_PORT returns unauthenticated 200 OK <html>Rclone GUI</html> on both / and /metrics,
    // while the RC API listener on APP_PORT + 1 (--api-addr) returns 401 Unauthorized without credentials
    // and 200 OK with Basic Auth on BOTH /metrics and /core/version -> passes!
    // And if the RC API listener on APP_PORT + 1 returns 200 WITHOUT credentials, it is rejected (is_err())!
    {
        let server_gui = start_local_http_server(|_method, path, _auth| {
            if path == "/" || path == "/metrics" {
                return (200, "text/html", "<html>Rclone GUI</html>\n".to_string());
            }
            (200, "text/html", "<html>Rclone GUI</html>\n".to_string())
        })
        .await;

        let expected_auth = "Basic Z3VpX3VzZXI6Z3VpX3Bhc3M=";
        let server_api = start_local_http_server(move |method, path, auth| {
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
                if auth != Some(expected_auth) {
                    return (
                        401,
                        "application/json",
                        "{\"error\":\"unauthorized\"}\n".to_string(),
                    );
                }
                return (
                    200,
                    "application/json",
                    "{\"version\":\"1.75.2\"}\n".to_string(),
                );
            }
            (404, "text/plain", "Not Found\n".to_string())
        })
        .await;

        // 4a: Success with protected API server on --api-addr
        let root = create_isolated_test_dir("rclone-split-port-gui-live");
        let env_cfg = PackageExecutionEnv::isolated(&root);
        let env_file = root.join("etc/rclone/rclone.env");
        fs::create_dir_all(env_file.parent().unwrap()).unwrap();
        fs::write(
            &env_file,
            "RCLONE_RC_USER=\"gui_user\"\nRCLONE_RC_PASS=\"gui_pass\"\n",
        )
        .unwrap();

        // Write rclone.service with --api-addr
        let svc_file = root.join("etc/systemd/system/rclone.service");
        fs::create_dir_all(svc_file.parent().unwrap()).unwrap();
        fs::write(
                &svc_file,
                format!(
                    "[Unit]\nDescription=Rclone GUI\n[Service]\nExecStart=/usr/bin/rclone gui --addr=127.0.0.1:{} --api-addr=127.0.0.1:{} --enable-metrics --no-open-browser\n",
                    server_gui.port, server_api.port
                ),
            ).unwrap();

        let executor = DeclarativePackageExecutor::new(env_cfg);
        let mut vars = HashMap::new();
        vars.insert("APP_PORT".to_string(), server_gui.port.to_string());
        vars.insert("RCLONE_API_PORT".to_string(), server_api.port.to_string());
        let step = DeclarativeStep::WaitForHttpReady {
            path: "/metrics".to_string(),
            progress_pct: 98,
            description: "Verifying split-port Rclone GUI readiness".to_string(),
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
        assert!(
            res.is_ok(),
            "split-port gui mode must succeed when RC API is protected: {:?}",
            res
        );
        let _ = fs::remove_dir_all(&root);

        // 4b: RC API listener on --api-addr returns 200 WITHOUT credentials -> must be rejected (is_err())!
        let server_api_unauth = start_local_http_server(|method, path, _auth| {
            if path == "/metrics" && method == "GET" {
                return (401, "text/plain", "Unauthorized\n".to_string());
            }
            if path == "/core/version" && method == "POST" {
                // Unauthenticated request returns 200 -> auth bypass!
                return (
                    200,
                    "application/json",
                    "{\"version\":\"1.75.2\"}\n".to_string(),
                );
            }
            (404, "text/plain", "Not Found\n".to_string())
        })
        .await;

        let root_bypass = create_isolated_test_dir("rclone-split-port-bypass-live");
        let env_cfg_bypass = PackageExecutionEnv::isolated(&root_bypass);
        let env_file_bypass = root_bypass.join("etc/rclone/rclone.env");
        fs::create_dir_all(env_file_bypass.parent().unwrap()).unwrap();
        fs::write(
            &env_file_bypass,
            "RCLONE_RC_USER=\"gui_user\"\nRCLONE_RC_PASS=\"gui_pass\"\n",
        )
        .unwrap();

        let svc_file_bypass = root_bypass.join("etc/systemd/system/rclone.service");
        fs::create_dir_all(svc_file_bypass.parent().unwrap()).unwrap();
        fs::write(
                &svc_file_bypass,
                format!(
                    "[Unit]\nDescription=Rclone GUI\n[Service]\nExecStart=/usr/bin/rclone gui --addr=127.0.0.1:{} --api-addr=127.0.0.1:{} --enable-metrics --no-open-browser\n",
                    server_gui.port, server_api_unauth.port
                ),
            ).unwrap();

        let executor_bypass = DeclarativePackageExecutor::new(env_cfg_bypass);
        let mut vars_bypass = HashMap::new();
        vars_bypass.insert("APP_PORT".to_string(), server_gui.port.to_string());
        vars_bypass.insert(
            "RCLONE_API_PORT".to_string(),
            server_api_unauth.port.to_string(),
        );

        let res_bypass = executor_bypass
            .run_single_step(
                &recipe,
                &step,
                &mut vars_bypass,
                &mut RollbackJournal::new(None),
                &CancellationToken::new(),
            )
            .await;
        assert!(
            res_bypass.is_err(),
            "RC API listener returning 200 without credentials must be rejected with Err: {:?}",
            res_bypass
        );
        let _ = fs::remove_dir_all(&root_bypass);
    }

    // 5. Case 5 (Non-rclone package "netdata" when /etc/rclone/rclone.env exists): no Authorization header sent -> passes
    {
        let seen_auth_headers = Arc::new(StdMutex::new(Vec::<Option<String>>::new()));
        let headers_tracker = seen_auth_headers.clone();
        let server = start_local_http_server(move |_method, path, auth| {
            headers_tracker
                .lock()
                .unwrap()
                .push(auth.map(|s| s.to_string()));
            if path == "/api/v1/info" {
                (
                    200,
                    "application/json",
                    "{\"version\":\"1.47.0\"}\n".to_string(),
                )
            } else {
                (200, "text/plain", "ok\n".to_string())
            }
        })
        .await;

        let root = create_isolated_test_dir("rclone-non-rclone-netdata-live");
        let env_cfg = PackageExecutionEnv::isolated(&root);
        // Intentionally create /etc/rclone/rclone.env inside root
        let rclone_env_file = root.join("etc/rclone/rclone.env");
        fs::create_dir_all(rclone_env_file.parent().unwrap()).unwrap();
        fs::write(
            &rclone_env_file,
            "RCLONE_RC_USER=\"admin\"\nRCLONE_RC_PASS=\"mysecret\"\n",
        )
        .unwrap();

        let netdata_recipe = get_declarative_recipe("netdata").expect("netdata recipe must exist");
        let executor = DeclarativePackageExecutor::new(env_cfg);
        let mut vars = HashMap::new();
        vars.insert("APP_PORT".to_string(), server.port.to_string());
        let step = DeclarativeStep::WaitForHttpReady {
            path: "/api/v1/info".to_string(),
            progress_pct: 98,
            description: "Verifying Netdata HTTP listener readiness".to_string(),
        };

        let res = executor
            .run_single_step(
                &netdata_recipe,
                &step,
                &mut vars,
                &mut RollbackJournal::new(None),
                &CancellationToken::new(),
            )
            .await;
        assert!(res.is_ok(), "readiness for netdata must succeed: {:?}", res);

        let recorded_headers = seen_auth_headers.lock().unwrap().clone();
        assert!(
            !recorded_headers.is_empty(),
            "netdata server must have received requests"
        );
        for auth in &recorded_headers {
            assert!(
                auth.is_none(),
                "non-rclone package probe must never send an Authorization header, got: {:?}",
                auth
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}

fn create_test_rclone_zip(staging_dir: &Path, reported_version: &str) -> (PathBuf, String) {
    let bin_path = staging_dir.join("rclone");
    let c_code = format!(
            "#include <stdio.h>\nint main(int argc, char** argv) {{ puts(\"rclone {}\"); return 0; }}\n",
            reported_version
        );
    let mut child = std::process::Command::new("gcc")
        .args(["-x", "c", "-", "-o", &bin_path.to_string_lossy()])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("gcc must be available for testing ELF binary verification");
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(c_code.as_bytes());
    }
    assert!(child.wait().unwrap().success());

    let zip_path = staging_dir.join("test_rclone.zip");
    let status = std::process::Command::new("zip")
        .args([
            "-j",
            &zip_path.to_string_lossy(),
            &bin_path.to_string_lossy(),
        ])
        .status()
        .expect("zip command must succeed");
    assert!(status.success());

    let zip_bytes = fs::read(&zip_path).unwrap();
    let mut hasher = Sha256::new();
    hasher.update(&zip_bytes);
    let sha256_hex = format!("{:x}", hasher.finalize());

    (zip_path, sha256_hex)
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

#[tokio::test]
async fn test_rclone_upgrade_and_rollback_preserve_distro_and_operator_binaries() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("rclone-symlink-dest");
    let work_dir = create_isolated_test_dir("rclone-symlink-work");

    let operator = root.join("usr/local/bin/rclone");
    fs::create_dir_all(operator.parent().unwrap()).unwrap();
    fs::write(&operator, b"operator payload").unwrap();

    let distro = root.join("usr/bin/rclone");
    fs::create_dir_all(distro.parent().unwrap()).unwrap();
    fs::write(&distro, b"distro payload").unwrap();

    let managed = root.join(RCLONE_BIN.trim_start_matches('/'));
    let owner = root.join(RCLONE_BIN_OWNER.trim_start_matches('/'));
    fs::create_dir_all(managed.parent().unwrap()).unwrap();
    fs::write(&managed, b"prior managed payload").unwrap();
    fs::write(&owner, b"rclone\n").unwrap();

    // Stage zip with matching target version 1.75.2
    let (zip_path, real_sha) = create_test_rclone_zip(&work_dir, "v1.75.2");

    let env_cfg = PackageExecutionEnv::isolated(&root);
    let executor = DeclarativePackageExecutor::new(env_cfg);
    let recipe = get_declarative_recipe("rclone").unwrap();

    let step = DeclarativeStep::InstallRcloneBinary {
        progress_pct: 60,
        description: "Upgrading the managed Rclone binary".to_string(),
    };

    let mut vars = HashMap::new();
    vars.insert("AF_TARGET_VERSION".to_string(), "1.75.2".to_string());
    vars.insert(
        "RCLONE_ARCHIVE_PATH".to_string(),
        zip_path.to_string_lossy().to_string(),
    );
    vars.insert("RCLONE_ARCHIVE_SHA256".to_string(), real_sha);

    let mut journal = RollbackJournal::new(Some(root.clone()));
    let res = executor
        .run_single_step(
            &recipe,
            &step,
            &mut vars,
            &mut journal,
            &CancellationToken::new(),
        )
        .await;
    res.unwrap();
    assert_ne!(fs::read(&managed).unwrap(), b"prior managed payload");
    assert_eq!(fs::read(&distro).unwrap(), b"distro payload");
    assert_eq!(fs::read(&operator).unwrap(), b"operator payload");

    let _notes = journal.rollback(&executor.runner).await;
    assert_eq!(fs::read(&managed).unwrap(), b"prior managed payload");
    assert_eq!(fs::read(&distro).unwrap(), b"distro payload");
    assert_eq!(fs::read(&operator).unwrap(), b"operator payload");

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&work_dir);
}
