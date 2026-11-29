use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn subprocess(test: &str) -> bool {
    const CHILD: &str = "AF_LIFECYCLE_TEST_CHILD";
    if env::var(CHILD).as_deref() == Ok(test) {
        return false;
    }
    assert!(std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .status()
        .unwrap()
        .success());
    true
}

fn fixture_root() -> PathBuf {
    let dir_name = format!("ar-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let base = env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let candidate = base.join(&dir_name);
    let root = if candidate.join("installer.sock").as_os_str().len() < 95 {
        candidate
    } else {
        PathBuf::from("/tmp").join(dir_name)
    };
    fs::create_dir(&root).unwrap();
    env::set_var("AETHERFLOW_FS_ROOT", &root);
    env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
    env::set_var(
        "AETHERFLOW_ALLOWED_RUNNER_UIDS",
        unsafe { libc::geteuid() }.to_string(),
    );
    let mut packages: Vec<af_models::Package> =
        serde_json::from_str(EMBEDDED_PACKAGES_JSON).unwrap();
    for name in ["fixture", "queued", "unrelated"] {
        packages.push(af_models::Package {
            name: name.into(),
            service_name: name.into(),
            ..Default::default()
        });
    }
    let catalog = root.join("packages.json");
    fs::write(&catalog, serde_json::to_vec(&packages).unwrap()).unwrap();
    let automation = root.join("package_automation.json");
    fs::write(&automation, EMBEDDED_AUTOMATION_JSON).unwrap();
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", catalog);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", automation);
    root
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn receipt(unit: &str, status: &str) -> SelfUpdateJobStatus {
    SelfUpdateJobStatus {
        status: status.into(),
        completed: false,
        success: false,
        job_unit: unit.into(),
        error: String::new(),
        exit_code: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surviving_runner_child_retains_maintenance_after_runner_crash() {
    use std::io::{Read, Write};
    const WORKER: &str = "AF_SURVIVING_RUNNER_ROOT";
    let test = "lifecycle_tests::surviving_runner_child_retains_maintenance_after_runner_crash";
    if let Some(root) = env::var_os(WORKER) {
        let root = PathBuf::from(root);
        let cfg = af_release::ReleaseConfig::for_root(&root);
        let database = af_release::config::try_resolve_db_path(&cfg, None)
            .unwrap()
            .path;
        let conn = rusqlite::Connection::open(&database).unwrap();
        let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
        conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id) VALUES ('fixture','job','update','updating','now',?1)", [&owner.id]).unwrap();
        let guard = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
        env::set_var("AETHERFLOW_TEST_REAL_COMMAND_RUNNER", "1");
        PACKAGE_MAINTENANCE_LEASE
            .scope(std::sync::Arc::new(guard), async {
                TokioCommandRunner
                    .run_command(
                        "/bin/sh",
                        &[
                            "-c".into(),
                            "printf ready > \"$1\"; read -r release < \"$2\"".into(),
                            "fixture".into(),
                            root.join("ready").to_string_lossy().into_owned(),
                            root.join("release").to_string_lossy().into_owned(),
                        ],
                        &[],
                        &CancellationToken::new(),
                    )
                    .await
                    .unwrap();
            })
            .await;
        drop(owner);
        return;
    }
    let root = env::temp_dir().join(format!("af-survivor-{}", uuid::Uuid::new_v4()));
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .args([root.join("ready"), root.join("release")])
        .status()
        .unwrap()
        .success());
    let mut worker = std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(WORKER, &root)
        .spawn()
        .unwrap();
    let mut ready = String::new();
    std::fs::File::open(root.join("ready"))
        .unwrap()
        .read_to_string(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready");
    worker.kill().unwrap();
    worker.wait().unwrap();
    assert!(acquire_lifecycle_admission_lock(Some(&root)).is_err());
    let status: String = conn
        .query_row("SELECT status FROM package_lifecycle_jobs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "updating");
    std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("release"))
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    let lock_path = af_release::ensure_interoperable_maintenance_lock_file(&cfg).unwrap();
    assert!(std::process::Command::new("flock")
        .arg("-w")
        .arg("5")
        .arg(lock_path)
        .arg("/bin/true")
        .status()
        .unwrap()
        .success());
    let admission = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    af_release::admin::ensure_no_active_package_lifecycle_jobs(
        &cfg,
        af_release::ReleaseCommand::Deploy,
    )
    .unwrap();
    let status: String = conn
        .query_row("SELECT status FROM package_lifecycle_jobs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "interrupted");
    drop((admission, conn));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uds_reservation_covers_post_script_callbacks_and_conflicting_cli_process() {
    let test =
        "lifecycle_tests::uds_reservation_covers_post_script_callbacks_and_conflicting_cli_process";
    if env::var_os("AF_DIRECT_CLI_FIXTURE").is_some() {
        let result =
            dispatch_package_action_with_options("remove", "fixture", "unused", 0, false, |_| {})
                .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains(&LifecycleBusy.to_string()));
        return;
    }
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    let queued_owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    let job = uuid::Uuid::new_v4().to_string();
    for (package, identity, lease) in [
        ("fixture", job.as_str(), &owner),
        ("queued", "queued-job", &queued_owner),
    ] {
        conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units)
            VALUES (?1,?2,'update','updating','now',?3,?4)", rusqlite::params![package, identity, lease.id, format!("[\"{package}.service\"]")]).unwrap();
    }
    let fake_systemctl = root.join("systemctl");
    executable(&fake_systemctl, "#!/bin/sh\nexit 0\n");
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", &fake_systemctl);
    env::set_var(
        "PATH",
        format!("{}:{}", root.display(), env::var("PATH").unwrap()),
    );
    let socket = root.join("runner.sock");
    env::set_var("AETHERFLOW_RUNNER_SOCK", &socket);
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let root_handler = root.clone();
    let app = Router::new()
        .route(
            "/v1/package",
            post(move |Json(req): Json<PackageRunnerRequest>| {
                let mut execution = PackageExecutionEnv::isolated(&root_handler);
                execution.lifecycle_job_id = req.lifecycle_job_id;
                let action = PackageAction::parse(&req.action).unwrap();
                let recipe = package_executor::DeclarativePackageRecipe {
                    package_id: req.package_id.clone(),
                    label: "Isolated fixture".into(),
                    default_port: 0,
                    service_name: req.package_id.clone(),
                    lock_file: format!("/install/.{}.lock", req.package_id),
                    apply_systemd_sandbox: false,
                    install_steps: vec![],
                    update_steps: vec![],
                    remove_steps: vec![],
                };
                async move {
                    let stream = package_executor::execute_declarative_recipe_stream(
                        std::sync::Arc::new(package_executor::DeclarativePackageExecutor::new(
                            execution,
                        )),
                        recipe,
                        action,
                        CancellationToken::new(),
                    );
                    Response::new(Body::from_stream(stream))
                }
            }),
        )
        .route("/v1/systemctl", post(handle_systemctl))
        .route("/v1/sandbox", post(handle_sandbox));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(serve_runner_connections(listener, app, async {
        let _ = shutdown_rx.await;
    }));
    let (post_script_tx, post_script_rx) = tokio::sync::oneshot::channel();
    let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
    let api = tokio::spawn(PACKAGE_JOB_ID.scope(job.clone(), async move {
        dispatch_systemctl("fixture.service", "stop").await.unwrap();
        dispatch_package_action_with_options("update", "fixture", "unused", 0, false, |_| {})
            .await
            .unwrap();
        post_script_tx.send(()).unwrap();
        finish_rx.await.unwrap();
        dispatch_systemctl("fixture.service", "start")
            .await
            .unwrap();
    }));
    post_script_rx.await.unwrap();
    assert!(root.join("install/.fixture.lock").is_file());
    for action in ["update", "remove"] {
        let error =
            dispatch_package_action_with_options(action, "fixture", "unused", 0, false, |_| {})
                .await
                .unwrap_err();
        // Package streams carry the sanitized terminal error line; typed
        // HTTP conflicts are specific to service-control responses.
        assert!(
            error.to_string().contains(&LifecycleBusy.to_string()),
            "{error:#}"
        );
    }
    assert!(dispatch_systemctl("fixture.service", "restart")
        .await
        .is_err());
    assert!(dispatch_systemctl("aetherflow-api", "restart-deferred")
        .await
        .is_err());
    let sandbox_owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('sonarr','sandbox-job','update','updating','now',?1,'[\"sonarr.service\"]')", [&sandbox_owner.id]).unwrap();
    let sandbox_root = root.join("sandbox");
    env::set_var("AETHERFLOW_SYSTEMD_ROOT", &sandbox_root);
    assert!(dispatch_sandbox_apply("sonarr")
        .await
        .unwrap_err()
        .to_string()
        .contains(&LifecycleBusy.to_string()));
    assert!(!sandbox_root.exists());
    PACKAGE_JOB_ID
        .scope("sandbox-job".to_string(), async {
            dispatch_sandbox_apply("sonarr").await.unwrap();
        })
        .await;
    assert!(sandbox_root
        .join("sonarr.service.d/10-aetherflow-sandbox.conf")
        .is_file());
    assert!(!sandbox_root
        .join("sonarr.service.d/aetherflow-sandbox.conf")
        .exists());
    assert!(apply_package_sandbox_local("not-a-managed-package")
        .await
        .is_err());
    PACKAGE_JOB_ID
        .scope(job.clone(), async {
            assert!(dispatch_package_action_with_options(
                "remove",
                "fixture",
                "unused",
                0,
                false,
                |_| {}
            )
            .await
            .is_err());
        })
        .await;
    dispatch_package_action_with_options("install", "unrelated", "unused", 0, false, |_| {})
        .await
        .unwrap();
    assert!(std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("AF_DIRECT_CLI_FIXTURE", "1")
        .status()
        .unwrap()
        .success());
    finish_tx.send(()).unwrap();
    api.await.unwrap();
    {
        let _admission = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
        conn.execute(
            "UPDATE package_lifecycle_jobs SET status='completed' WHERE job_id=?1",
            [&job],
        )
        .unwrap();
    }
    dispatch_package_action_with_options("remove", "fixture", "unused", 0, false, |_| {})
        .await
        .unwrap();
    assert!(!root.join("install/.fixture.lock").exists());
    PACKAGE_JOB_ID
        .scope("queued-job".into(), async {
            dispatch_package_action_with_options("update", "queued", "unused", 0, false, |_| {})
                .await
                .unwrap();
        })
        .await;
    shutdown_tx.send(()).unwrap();
    server.await.unwrap().unwrap();
    drop((owner, queued_owner, conn));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_status_waits_for_live_admission_then_trusts_unit_and_terminal_writer() {
    let test = "lifecycle_tests::launch_status_waits_for_live_admission_then_trusts_unit_and_terminal_writer";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    env::set_var("AETHERFLOW_ENABLE_RUST_RELEASE", "1");
    env::remove_var("AETHERFLOW_FORCE_BASH_RELEASE");
    let barrier = root.join("launch.sock");
    let listener = tokio::net::UnixListener::bind(&barrier).unwrap();
    let state = root.join("unit-state");
    fs::write(&state, "LoadState=not-found\nActiveState=inactive\n").unwrap();
    let systemctl = root.join("fake-systemctl");
    executable(
        &systemctl,
        &format!("#!/bin/sh\ncat '{}'\n", state.display()),
    );
    let systemd_run = root.join("fake-systemd-run");
    executable(&systemd_run, &format!("#!/usr/bin/python3\nimport socket\nconnection=socket.socket(socket.AF_UNIX)\nconnection.connect({:?})\nconnection.sendall(b'R')\nconnection.recv(1)\nopen({:?},'w').write('LoadState=loaded\\nActiveState=active\\nSubState=running\\n')\n", barrier, state));
    let cli = root.join("fake-af");
    executable(&cli, "#!/bin/sh\nexit 0\n");
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", systemctl);
    env::set_var("AETHERFLOW_SYSTEMD_RUN_BIN", systemd_run);
    env::set_var("AETHERFLOW_CLI_BIN", cli);
    let launch = tokio::spawn(execute_self_update_request_owned());
    let (mut connection, _) = listener.accept().await.unwrap();
    let mut entered = [0u8];
    connection.read_exact(&mut entered).await.unwrap();
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let dir = resolve_self_update_jobs_dir_for_cfg(&cfg).unwrap();
    let path = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .unwrap();
    let unit = path.file_stem().unwrap().to_str().unwrap();
    let pending = query_self_update_job_at(unit, &path).await.unwrap();
    assert_eq!(pending.status, "launching");
    assert!(!pending.completed);
    assert!(!discover_system_update(&cfg).await.unwrap().completed);
    connection.write_all(b"G").await.unwrap();
    let (code, response) = launch.await.unwrap();
    assert_eq!(code, StatusCode::OK, "{}", response.error);
    assert_eq!(
        query_self_update_job_at(unit, &path).await.unwrap().status,
        "running"
    );
    let terminal = SelfUpdateJobStatus {
        status: "succeeded".into(),
        completed: true,
        success: true,
        job_unit: unit.into(),
        error: String::new(),
        exit_code: Some(0),
    };
    write_self_update_job_status_atomic(&path, &terminal).unwrap();
    write_self_update_job_status_atomic(&path, &pending).unwrap();
    assert_eq!(
        query_self_update_job_at(unit, &path).await.unwrap(),
        terminal
    );
    assert!(claim_self_update_job(&path, unit).is_err());
    fs::remove_dir_all(root).unwrap();
}

async fn execute_self_update_request_owned() -> (StatusCode, RunnerResponse) {
    execute_self_update_request(
        &SelfUpdateRequest {
            command: "deploy".into(),
            channel: "nightly".into(),
        },
        true,
    )
    .await
}

#[tokio::test]
async fn orphan_launch_unknown_state_and_late_worker_are_reconciled_without_false_success() {
    let test = "lifecycle_tests::orphan_launch_unknown_state_and_late_worker_are_reconciled_without_false_success";
    if let Some(path) = env::var_os("AF_LAUNCH_OWNER_WORKER") {
        use std::io::{Read, Write};
        let path = PathBuf::from(path);
        let owner = job_receipts::begin_launch(&path).unwrap();
        let unit = "aetherflow-self-update-deploy-nightly-aabbccdd.service";
        write_self_update_job_status_atomic(&path, &receipt(unit, "launching")).unwrap();
        println!("LAUNCH_READY");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0u8]).unwrap();
        drop(owner);
        return;
    }
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let path = root.join("job.json");
    let unit = "aetherflow-self-update-deploy-nightly-aabbccdd.service";
    let launching = receipt(unit, "launching");
    let mut launcher = std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("AF_LAUNCH_OWNER_WORKER", &path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::BufRead;
        let mut output = std::io::BufReader::new(launcher.stdout.take().unwrap());
        loop {
            let mut line = String::new();
            assert_ne!(output.read_line(&mut line).unwrap(), 0);
            if line.contains("LAUNCH_READY") {
                break;
            }
        }
    }
    let systemctl = root.join("systemctl");
    executable(&systemctl, "#!/bin/sh\nexit 1\n");
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", &systemctl);
    assert_eq!(
        query_self_update_job_at(unit, &path).await.unwrap(),
        launching
    );
    launcher.kill().unwrap();
    launcher.wait().unwrap();
    assert_eq!(
        query_self_update_job_at(unit, &path).await.unwrap_err().0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        serde_json::from_slice::<SelfUpdateJobStatus>(&fs::read(&path).unwrap()).unwrap(),
        launching
    );
    executable(
        &systemctl,
        "#!/bin/sh\nprintf 'LoadState=not-found\\nActiveState=inactive\\n'\n",
    );
    let failed = query_self_update_job_at(unit, &path).await.unwrap();
    assert!(failed.completed && !failed.success);
    assert!(failed.error.contains("without writing completion"));
    assert!(claim_self_update_job(&path, unit).is_err());
    write_self_update_job_status_atomic(&path, &receipt(unit, "running")).unwrap();
    assert_eq!(query_self_update_job_at(unit, &path).await.unwrap(), failed);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_receipt_wins_over_inflight_unit_probe() {
    let test = "lifecycle_tests::terminal_receipt_wins_over_inflight_unit_probe";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let path = root.join("job.json");
    let unit = "aetherflow-self-update-deploy-nightly-aabbccdd.service";
    let running = receipt(unit, "running");
    write_self_update_job_status_atomic(&path, &running).unwrap();
    let socket = root.join("status.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let systemctl = root.join("systemctl");
    executable(&systemctl, &format!("#!/usr/bin/python3\nimport socket\nconnection=socket.socket(socket.AF_UNIX)\nconnection.connect({:?})\nconnection.sendall(b'R')\nconnection.recv(1)\nprint('LoadState=not-found\\nActiveState=inactive')\n", socket));
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", systemctl);
    let status_path = path.clone();
    let status = tokio::spawn(async move { query_self_update_job_at(unit, &status_path).await });
    let (mut connection, _) = listener.accept().await.unwrap();
    let mut entered = [0u8];
    connection.read_exact(&mut entered).await.unwrap();
    let terminal = SelfUpdateJobStatus {
        status: "succeeded".into(),
        completed: true,
        success: true,
        job_unit: unit.into(),
        error: String::new(),
        exit_code: Some(0),
    };
    write_self_update_job_status_atomic(&path, &terminal).unwrap();
    connection.write_all(b"G").await.unwrap();
    assert_eq!(status.await.unwrap().unwrap(), terminal);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_core_restart_reserves_timer_window_and_records_worker_completion() {
    let test = "lifecycle_tests::deferred_core_restart_reserves_timer_window_and_records_worker_completion";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let scheduler_args = root.join("scheduler-args.json");
    executable(&root.join("systemd-run"), &format!("#!/usr/bin/python3\nimport json,sys\nwith open({:?},'w') as output: json.dump(sys.argv[1:],output)\n", scheduler_args));
    env::set_var(
        "PATH",
        format!("{}:{}", root.display(), env::var("PATH").unwrap()),
    );
    let probe = root.join("probe");
    executable(&probe, "#!/usr/bin/python3\nimport sys\nprint('LoadState=loaded\\nActiveState=active\\nSubState=waiting' if sys.argv[-1].endswith('.timer') else 'LoadState=not-found\\nActiveState=inactive')\n");
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", probe);
    let (code, Json(response)) = handle_systemctl(Json(SystemctlRequest {
        service: "aetherflow-api".into(),
        action: "restart-deferred".into(),
        lifecycle_job_id: String::new(),
    }))
    .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{}", response.error);
    let payload: serde_json::Value = serde_json::from_str(&response.output).unwrap();
    let unit = payload["job_unit"].as_str().unwrap();
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let path = resolve_self_update_jobs_dir_for_cfg(&cfg)
        .unwrap()
        .join(format!("{unit}.json"));
    assert_eq!(
        query_self_update_job_at(unit, &path).await.unwrap().status,
        "running"
    );
    assert!(acquire_package_maintenance_guard(
        Some(&root),
        af_release::lifecycle::ReservationTarget::Package("unrelated"),
        "",
        Some("install")
    )
    .await
    .is_err());
    let socket = root.join("restart.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let control = root.join("control");
    let commands = root.join("commands");
    executable(&control, &format!("#!/usr/bin/python3\nimport socket,sys\nopen({:?},'a').write(sys.argv[1]+'\\n')\nif sys.argv[1]=='restart':\n connection=socket.socket(socket.AF_UNIX)\n connection.connect({:?})\n connection.sendall(b'R')\n connection.recv(1)\n", commands, socket));
    let lock_path = resolve_self_update_lock_path_for_cfg(&cfg).unwrap();
    let arguments: Vec<String> =
        serde_json::from_slice(&fs::read(scheduler_args).unwrap()).unwrap();
    let receipt_identity = (
        arguments[arguments.len() - 2].parse::<u64>().unwrap(),
        arguments[arguments.len() - 1].parse::<u64>().unwrap(),
    );
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(&lock_path).unwrap();
    let exclusion = af_release::ReleaseLockGuard::acquire(&lock_path, Duration::ZERO).unwrap();
    let mut worker = Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("core_restart_worker.sh"),
            "core-restart-fixture",
        ])
        .arg("aetherflow-api")
        .arg(&path)
        .arg(unit)
        .arg(&lock_path)
        .arg(&control)
        .arg(metadata.dev().to_string())
        .arg(metadata.ino().to_string())
        .arg(receipt_identity.0.to_string())
        .arg(receipt_identity.1.to_string())
        .spawn()
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    assert!(!commands.exists());
    drop(exclusion);
    let (mut connection, _) = listener.accept().await.unwrap();
    let mut entered = [0u8];
    connection.read_exact(&mut entered).await.unwrap();
    assert!(acquire_lifecycle_admission_lock(Some(&root)).is_err());
    assert!(
        !query_self_update_job_at(unit, &path)
            .await
            .unwrap()
            .completed
    );
    connection.write_all(b"G").await.unwrap();
    assert!(worker.wait().await.unwrap().success());
    let completed = query_self_update_job_at(unit, &path).await.unwrap();
    assert!(completed.completed && completed.success);
    assert_eq!(
        fs::read_to_string(&commands).unwrap(),
        "restart\nis-active\n"
    );
    assert!(Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("core_restart_worker.sh"),
            "late-core-fixture"
        ])
        .arg("aetherflow-api")
        .arg(&path)
        .arg(unit)
        .arg(&lock_path)
        .arg(&control)
        .arg(metadata.dev().to_string())
        .arg(metadata.ino().to_string())
        .arg(receipt_identity.0.to_string())
        .arg(receipt_identity.1.to_string())
        .output()
        .await
        .unwrap()
        .status
        .code()
        .is_some_and(|code| code != 0));
    assert_eq!(
        fs::read_to_string(&commands).unwrap(),
        "restart\nis-active\n"
    );
    drop(
        acquire_package_maintenance_guard(
            Some(&root),
            af_release::lifecycle::ReservationTarget::Package("unrelated"),
            "",
            Some("install"),
        )
        .await
        .unwrap(),
    );
    executable(&root.join("probe"), "#!/usr/bin/python3\nimport sys\nprint('LoadState=loaded\\nActiveState=active\\nSubState=elapsed' if sys.argv[-1].endswith('.timer') else 'LoadState=not-found\\nActiveState=inactive')\n");
    let orphan_unit = build_self_update_transient_unit_name("restart", "expired");
    let orphan_path = path.parent().unwrap().join(format!("{orphan_unit}.json"));
    let owner = job_receipts::begin_launch(&orphan_path).unwrap();
    job_receipts::write(&orphan_path, &receipt(&orphan_unit, "launching")).unwrap();
    drop(owner);
    let expired = query_self_update_job_at(&orphan_unit, &orphan_path)
        .await
        .unwrap();
    assert!(expired.completed && !expired.success);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core_restart_worker_refuses_lock_swaps_without_creating_targets() {
    use std::os::unix::fs::{symlink, MetadataExt};
    let test = "lifecycle_tests::core_restart_worker_refuses_lock_swaps_without_creating_targets";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let control = root.join("control");
    let commands = root.join("commands");
    executable(
        &control,
        &format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> {:?}\n", commands),
    );
    for variant in [
        "symlink",
        "missing",
        "directory",
        "fifo",
        "replacement",
        "ancestor",
        "receipt-directory-replacement",
    ] {
        let directory = root.join(variant);
        fs::create_dir_all(&directory).unwrap();
        let lock = directory.join("maintenance.lock");
        let scheduled = af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO).unwrap();
        let metadata = fs::metadata(&lock).unwrap();
        let receipt_directory = root.join(format!("{variant}-receipts"));
        fs::create_dir_all(&receipt_directory).unwrap();
        let receipt = receipt_directory.join("job.json");
        let receipt_identity = {
            let owner = job_receipts::begin_launch(&receipt).unwrap();
            owner.directory_identity().unwrap()
        };
        let unit = build_self_update_transient_unit_name("restart", "aetherflow-api");
        job_receipts::write(
            &receipt,
            &super::lifecycle_tests::receipt(&unit, "launching"),
        )
        .unwrap();
        let target = root.join(format!("arbitrary-{variant}"));
        fs::remove_file(&lock).unwrap();
        match variant {
            "symlink" => symlink(&target, &lock).unwrap(),
            "directory" => fs::create_dir(&lock).unwrap(),
            "fifo" => {
                assert!(std::process::Command::new("mkfifo")
                    .arg(&lock)
                    .status()
                    .unwrap()
                    .success());
            }
            "replacement" => fs::write(&lock, "different inode").unwrap(),
            "ancestor" => {
                let moved = root.join("moved-ancestor");
                fs::rename(&directory, &moved).unwrap();
                fs::write(moved.join("maintenance.lock"), "replacement").unwrap();
                symlink(&moved, &directory).unwrap();
            }
            "receipt-directory-replacement" => {
                let moved = root.join("moved-receipt-directory");
                fs::rename(&receipt_directory, &moved).unwrap();
                fs::create_dir(&receipt_directory).unwrap();
            }
            _ => {}
        }
        let result = Command::new("/bin/bash")
            .args(["-c", include_str!("core_restart_worker.sh"), "core-fixture"])
            .arg("aetherflow-api")
            .arg(&receipt)
            .arg(&unit)
            .arg(&lock)
            .arg(&control)
            .arg(metadata.dev().to_string())
            .arg(metadata.ino().to_string())
            .arg(receipt_identity.0.to_string())
            .arg(receipt_identity.1.to_string())
            .output()
            .await
            .unwrap();
        assert!(
            !result.status.success(),
            "unsafe variant {variant} was accepted"
        );
        assert!(!target.exists());
        assert!(!commands.exists());
        if variant != "receipt-directory-replacement" {
            // Refusal before the receipt directory is authenticated leaves the
            // original launching receipt unresolved; it must never claim success.
            let observed: SelfUpdateJobStatus =
                serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
            assert!(!observed.success);
            assert!(matches!(observed.status.as_str(), "launching" | "failed"));
        }
        drop(scheduled);
    }
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_detached_helper_does_not_capture_owned_restore_lock() {
    use futures::StreamExt;
    let test = "lifecycle_tests::legacy_detached_helper_does_not_capture_owned_restore_lock";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let common = root.join("common.sh");
    let helper = root.join("helper");
    let helper_socket = root.join("helper.sock");
    let listener = tokio::net::UnixListener::bind(&helper_socket).unwrap();
    executable(&helper, &format!("#!/usr/bin/python3\nimport socket\nconnection=socket.socket(socket.AF_UNIX)\nconnection.connect({:?})\nconnection.sendall(b'R')\nconnection.recv(1)\n", helper_socket));
    fs::write(
        &common,
        fs::read_to_string(source_root.join("packages/common.sh"))
            .unwrap()
            .replace("/usr/local/bin/af-certbot-sync", &helper.to_string_lossy()),
    )
    .unwrap();
    let scripts = root.join("packages/package/install");
    fs::create_dir_all(&scripts).unwrap();
    let script = format!("installpackage-hillclimb-{}", uuid::Uuid::new_v4());
    executable(&scripts.join(&script), &format!("#!/bin/bash\nexport LOCK_DIR={:?} LOGFILE={:?}\nsource {:?}\nwrite_lock fixture\nprintf 'installer done\\n'\n", root.join("install"), root.join("install.log"), common));
    env::set_current_dir(&root).unwrap();
    env::set_var("AETHERFLOW_PACKAGE_ENGINE", "legacy");
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','owned','update','updating','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
    let request = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "update".into(),
        script_name: script,
        lifecycle_job_id: "owned".into(),
        ..Default::default()
    };
    let guard = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let installer = package_executor::execute_package_request_stream(request).collect::<Vec<_>>();
    tokio::pin!(installer);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut installer)
            .await
            .is_err(),
        "an admitted installer must wait for a short maintenance lock"
    );
    drop(guard);
    let output = tokio::time::timeout(Duration::from_secs(5), installer)
        .await
        .unwrap();
    let output = output.into_iter().map(Result::unwrap).collect::<String>();
    assert!(output.contains("installer done"), "{output}");
    assert!(!output.contains("__RUNNER_EXIT_ERROR__"), "{output}");
    let (mut detached, _) = listener.accept().await.unwrap();
    let mut entered = [0];
    detached.read_exact(&mut entered).await.unwrap();
    let restore = acquire_package_maintenance_guard(
        Some(&root),
        af_release::lifecycle::ReservationTarget::Service("fixture.service"),
        "owned",
        None,
    )
    .await
    .unwrap();
    assert!(acquire_lifecycle_admission_lock(Some(&root)).is_err());
    drop(restore);
    let control = root.join("systemctl");
    executable(&control, "#!/bin/sh\nexit 0\n");
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", &control);
    env::set_var(
        "PATH",
        format!("{}:{}", root.display(), env::var("PATH").unwrap()),
    );
    let handoff = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let mut restoring = tokio::spawn(handle_systemctl(Json(SystemctlRequest {
        service: "fixture.service".into(),
        action: "start".into(),
        lifecycle_job_id: "owned".into(),
    })));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut restoring)
            .await
            .is_err()
    );
    assert!(acquire_lifecycle_admission_lock(Some(&root)).is_err());
    drop(handoff);
    let (code, Json(result)) = restoring.await.unwrap();
    assert_eq!(code, StatusCode::OK, "{}", result.error);
    assert!(acquire_package_maintenance_guard(
        Some(&root),
        af_release::lifecycle::ReservationTarget::Service("fixture.service"),
        "",
        None
    )
    .await
    .is_err());
    detached.write_all(b"G").await.unwrap();
    drop((conn, owner));
    env::set_current_dir(&source_root).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surviving_legacy_installer_keeps_exclusion_after_api_process_death() {
    let test =
        "lifecycle_tests::surviving_legacy_installer_keeps_exclusion_after_api_process_death";
    if let Some(root) = env::var_os("AF_LEGACY_CRASH_ROOT") {
        use futures::StreamExt;
        let root = PathBuf::from(root);
        env::set_var("AETHERFLOW_FS_ROOT", &root);
        env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
        env::set_current_dir(&root).unwrap();
        let cfg = af_release::ReleaseConfig::for_root(&root);
        let database = af_release::config::try_resolve_db_path(&cfg, None)
            .unwrap()
            .path;
        let conn = rusqlite::Connection::open(&database).unwrap();
        let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
        conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','owned-crash','update','updating','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
        let request = PackageRunnerRequest {
            package_id: "fixture".into(),
            action: "update".into(),
            script_name: "installpackage-legacy-crash-fixture".into(),
            lifecycle_job_id: "owned-crash".into(),
            ..Default::default()
        };
        let stream = package_executor::execute_package_request_stream(request);
        tokio::pin!(stream);
        while let Some(line) = stream.next().await {
            assert!(!line.unwrap().contains("__RUNNER_EXIT_ERROR__"));
        }
        return;
    }
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let helper_socket = root.join("helper.sock");
    let installer_socket = root.join("installer.sock");
    let helper_listener = tokio::net::UnixListener::bind(&helper_socket).unwrap();
    let installer_listener = tokio::net::UnixListener::bind(&installer_socket).unwrap();
    let gate = |socket: &Path| {
        format!("import socket; connection=socket.socket(socket.AF_UNIX); connection.connect({:?}); connection.sendall(b'R'); connection.recv(1)", socket)
    };
    let helper = root.join("helper");
    executable(
        &helper,
        &format!("#!/usr/bin/python3\n{}\n", gate(&helper_socket)),
    );
    let common = root.join("common.sh");
    fs::write(
        &common,
        fs::read_to_string(source_root.join("packages/common.sh"))
            .unwrap()
            .replace("/usr/local/bin/af-certbot-sync", &helper.to_string_lossy()),
    )
    .unwrap();
    let scripts = root.join("packages/package/install");
    fs::create_dir_all(&scripts).unwrap();
    executable(&scripts.join("installpackage-legacy-crash-fixture"), &format!("#!/bin/bash\nexport LOCK_DIR={:?} LOGFILE={:?}\nsource {:?}\nwrite_lock fixture\npython3 -c {:?}\n", root.join("install"), root.join("install.log"), common, gate(&installer_socket)));
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let mut api = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("AF_LEGACY_CRASH_ROOT", &root)
        .spawn()
        .unwrap();
    let (mut installer, _) =
        tokio::time::timeout(Duration::from_secs(5), installer_listener.accept())
            .await
            .unwrap()
            .unwrap();
    let (mut helper, _) = tokio::time::timeout(Duration::from_secs(5), helper_listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut ready = [0];
    installer.read_exact(&mut ready).await.unwrap();
    helper.read_exact(&mut ready).await.unwrap();
    api.kill().await.unwrap();
    api.wait().await.unwrap();
    helper.write_all(b"G").await.unwrap();
    assert!(
        acquire_lifecycle_admission_lock(Some(&root)).is_err(),
        "surviving installer must retain exclusion after API death and helper release"
    );
    installer.write_all(b"G").await.unwrap();
    let lock = resolve_self_update_lock_path_for_cfg(&cfg).unwrap();
    assert!(Command::new("flock")
        .arg("-w")
        .arg("5")
        .arg(lock)
        .arg("/bin/true")
        .status()
        .await
        .unwrap()
        .success());
    let _admission = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    af_release::admin::ensure_no_active_package_lifecycle_jobs(
        &cfg,
        af_release::ReleaseCommand::Deploy,
    )
    .unwrap();
    let status: String = conn
        .query_row("SELECT status FROM package_lifecycle_jobs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "interrupted");
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surviving_core_restart_controller_retains_lock_after_worker_death() {
    let test = "lifecycle_tests::surviving_core_restart_controller_retains_lock_after_worker_death";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let guard = acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let (device, inode) = guard.file_identity().unwrap();
    let lock = guard.path().to_owned();
    drop(guard);
    let unit = build_self_update_transient_unit_name("restart", "aetherflow-api");
    let status = root.join("receipt.json");
    let launch_owner = job_receipts::begin_launch(&status).unwrap();
    let receipt_identity = launch_owner.directory_identity().unwrap();
    job_receipts::write(&status, &receipt(&unit, "launching")).unwrap();
    drop(launch_owner);
    let socket = root.join("controller.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let control = root.join("systemctl");
    executable(&control, &format!("#!/usr/bin/python3\nimport socket\nconnection=socket.socket(socket.AF_UNIX)\nconnection.connect({:?})\nconnection.sendall(b'R')\nconnection.recv(1)\n", socket));
    let mut worker = Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("core_restart_worker.sh"),
            "worker-death-fixture",
        ])
        .arg("aetherflow-api")
        .arg(&status)
        .arg(&unit)
        .arg(&lock)
        .arg(&control)
        .arg(device.to_string())
        .arg(inode.to_string())
        .arg(receipt_identity.0.to_string())
        .arg(receipt_identity.1.to_string())
        .spawn()
        .unwrap();
    let (mut controller, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut ready = [0];
    controller.read_exact(&mut ready).await.unwrap();
    worker.kill().await.unwrap();
    worker.wait().await.unwrap();
    let excluded = acquire_lifecycle_admission_lock(Some(&root)).is_err();
    controller.write_all(b"G").await.unwrap();
    assert!(Command::new("flock")
        .arg("-w")
        .arg("5")
        .arg(&lock)
        .arg("/bin/true")
        .status()
        .await
        .unwrap()
        .success());
    assert!(
        excluded,
        "a surviving foreground controller must keep maintenance exclusion after worker death"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn update_launch_ack_preserves_fast_terminal_receipts_for_both_engines() {
    let test =
        "lifecycle_tests::update_launch_ack_preserves_fast_terminal_receipts_for_both_engines";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let scheduler = root.join("systemd-run-fixture");
    executable(
        &scheduler,
        r#"#!/bin/bash
set -eu
receipt=""
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--job-status-file" ]; then shift; receipt="$1"; fi
    shift
done
python3 - "$receipt" "$AF_TERMINAL_FIXTURE" <<'PYWORKER'
import fcntl, json, os, sys
path, status = sys.argv[1:]
with open(path + '.lock', 'a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(path) as source: value = json.load(source)
    value.update(status=status, completed=True, success=status == 'succeeded', exit_code=0 if status == 'succeeded' else 9, error='' if status == 'succeeded' else 'Fixture update failed.')
    with open(path + '.fixture', 'w') as target: json.dump(value, target)
    os.replace(path + '.fixture', path)
PYWORKER
"#,
    );
    let cli = root.join("af-fixture");
    executable(&cli, "#!/bin/sh\nexit 91\n");
    let legacy = root.join("release-fixture");
    executable(&legacy, "#!/bin/sh\nexit 92\n");
    env::set_var("AETHERFLOW_SYSTEMD_RUN_BIN", &scheduler);
    env::set_var("AETHERFLOW_CLI_BIN", cli);
    env::set_var("AETHERFLOW_RELEASE_MANAGER_SCRIPT", legacy);
    env::set_var("AETHERFLOW_ENABLE_RUST_RELEASE", "1");
    env::set_var("AETHERFLOW_ALLOW_ISOLATED_SYSTEMD_LIFECYCLE", "1");
    for engine in ["native_rust_release", "legacy_bash_release"] {
        env::set_var(
            "AETHERFLOW_FORCE_BASH_RELEASE",
            if engine == "legacy_bash_release" {
                "1"
            } else {
                "0"
            },
        );
        for status in ["succeeded", "failed"] {
            env::set_var("AF_TERMINAL_FIXTURE", status);
            let (code, response) = execute_self_update_request(
                &SelfUpdateRequest {
                    command: "deploy".into(),
                    channel: "stable".into(),
                },
                true,
            )
            .await;
            assert_eq!(code, StatusCode::OK, "{engine}: {}", response.error);
            assert!(
                response.success,
                "the request returns the authoritative receipt even when the operation failed"
            );
            let payload: Value = serde_json::from_str(&response.output).unwrap();
            assert_eq!(payload["engine"], engine);
            assert_eq!(
                payload["status"], status,
                "never acknowledge an already terminal job as initiated"
            );
            assert_eq!(payload["completed"], true);
            assert_eq!(payload["success"], status == "succeeded");
            assert_eq!(
                payload["exit_code"],
                if status == "succeeded" { 0 } else { 9 }
            );
            let observed = query_self_update_status_local(payload["job_unit"].as_str().unwrap())
                .await
                .unwrap();
            assert_eq!(observed.status, status);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn local_service_admission_types_reservation_and_updater_contention() {
    let test = "lifecycle_tests::local_service_admission_types_reservation_and_updater_contention";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','fixture-job','update','updating','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
    let error = acquire_package_maintenance_guard(
        Some(&root),
        af_release::lifecycle::ReservationTarget::Service("fixture"),
        "",
        None,
    )
    .await
    .expect_err("live package reservation must exclude unrelated local control");
    assert!(is_lifecycle_busy(&error), "{error:#}");
    drop(owner);
    conn.execute("UPDATE package_lifecycle_jobs SET status='completed'", [])
        .unwrap();
    let unit = build_self_update_transient_unit_name("deploy", "stable");
    let path = resolve_self_update_jobs_dir_for_cfg(&cfg)
        .unwrap()
        .join(format!("{unit}.json"));
    let launch_owner = job_receipts::begin_launch(&path).unwrap();
    write_self_update_job_status_atomic(&path, &receipt(&unit, "launching")).unwrap();
    let error = acquire_package_maintenance_guard(
        Some(&root),
        af_release::lifecycle::ReservationTarget::Service("fixture"),
        "",
        None,
    )
    .await
    .expect_err("an active updater must exclude local control");
    assert!(is_lifecycle_busy(&error), "{error:#}");
    drop(launch_owner);
    drop(conn);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_cancellation_after_output_eof_reaps_child_and_releases_locks() {
    use futures::StreamExt;
    let test =
        "lifecycle_tests::legacy_cancellation_after_output_eof_reaps_child_and_releases_locks";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let ready_socket = root.join("ready.sock");
    let listener = tokio::net::UnixListener::bind(&ready_socket).unwrap();
    let scripts = root.join("packages/package/install");
    fs::create_dir_all(&scripts).unwrap();
    executable(
        &scripts.join("installpackage-fixture"),
        &format!(
            "#!/bin/bash\nexec python3 -c 'import os, socket; open({:?}, \"w\").write(str(os.getpid())); os.close(1); os.close(2); connection=socket.socket(socket.AF_UNIX); connection.connect({:?}); connection.sendall(b\"R\"); connection.recv(1)'\n",
            root.join("pid").to_string_lossy(),
            ready_socket.to_string_lossy()
        ),
    );
    env::set_current_dir(&root).unwrap();
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','eof-owned','install','installing','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
    let request = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: "installpackage-fixture".into(),
        lifecycle_job_id: "eof-owned".into(),
        ..Default::default()
    };
    let stream = package_executor::execute_package_request_stream(request);
    tokio::pin!(stream);
    let (mut ready, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            connection = listener.accept() => connection.unwrap(),
            line = stream.next() => panic!("installer exited before readiness: {line:?}"),
        }
    })
    .await
    .unwrap();
    let mut marker = [0];
    ready.read_exact(&mut marker).await.unwrap();
    assert_eq!(marker, [b'R']);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(package_executor::cancel_package_execution("fixture"));
    let output = tokio::time::timeout(Duration::from_secs(5), stream.collect::<Vec<_>>()).await;
    let pid: i32 = fs::read_to_string(root.join("pid"))
        .unwrap()
        .parse()
        .unwrap();
    if output.is_err() {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    let output = output
        .expect("cancellation after both output pipes reach EOF must remain effective")
        .into_iter()
        .map(Result::unwrap)
        .collect::<String>();
    assert!(
        output.contains("operation cancelled for package 'fixture'"),
        "{output}"
    );
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "cancelled child must be reaped"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    assert!(!package_executor::is_package_execution_active("fixture"));
    assert!(af_release::ReleaseLockGuard::acquire(
        af_release::ensure_interoperable_maintenance_lock_file(&cfg).unwrap(),
        Duration::ZERO
    )
    .is_ok());
    drop((ready, owner, conn));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_output_overflow_is_truncated_and_reaps_child_before_releasing_maintenance() {
    use futures::StreamExt;
    let test = "lifecycle_tests::legacy_output_overflow_is_truncated_and_reaps_child_before_releasing_maintenance";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let scripts = root.join("packages/package/install");
    fs::create_dir_all(&scripts).unwrap();
    let script = "installpackage-overflow-fixture";
    executable(&scripts.join(script), &format!("#!/bin/bash\nexec python3 -c 'import os; open({:?}, \"w\").write(str(os.getpid())); os.write(1, b\"x\" * (2 * 1024 * 1024) + bytes([13]) + b\"finished\\n\")'\n", root.join("pid").to_string_lossy()));
    env::set_current_dir(&root).unwrap();
    env::set_var("AETHERFLOW_PACKAGE_ENGINE", "legacy");
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','output-owned','install','installing','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
    let request = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script.into(),
        lifecycle_job_id: "output-owned".into(),
        ..Default::default()
    };
    let stream = package_executor::execute_package_request_stream(request);
    tokio::pin!(stream);
    let lines = tokio::time::timeout(Duration::from_secs(5), stream.by_ref().collect::<Vec<_>>())
        .await
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert!(lines.iter().all(|line| line.len() <= 64 * 1024 + 1));
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("__RUNNER_EXIT_ERROR__")),
        "{:?}",
        lines
            .iter()
            .filter(|line| line.contains("__RUNNER_EXIT_ERROR__"))
            .collect::<Vec<_>>()
    );
    assert!(lines
        .iter()
        .any(|line| line == &format!("{}\n", "x".repeat(64 * 1024))));
    assert!(lines.iter().any(|line| line == "finished\n"));
    let pid: i32 = fs::read_to_string(root.join("pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "installer must be reaped"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    let _ = stream;
    assert!(af_release::ReleaseLockGuard::acquire(
        af_release::ensure_interoperable_maintenance_lock_file(&cfg).unwrap(),
        Duration::ZERO
    )
    .is_ok());
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_stream_restores_sandbox_journal_on_failure_and_commits_on_success() {
    use futures::StreamExt;
    let test =
        "lifecycle_tests::legacy_stream_restores_sandbox_journal_on_failure_and_commits_on_success";
    if subprocess(test) {
        return;
    }
    let root = fixture_root();
    let scripts = root.join("packages/package/install");
    fs::create_dir_all(&scripts).unwrap();
    let config_dir = root.join("config");
    fs::create_dir_all(&config_dir).unwrap();
    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"Fixture","description":"Test fixture","lock_file":"/install/.fixture.lock","category":"Media","service_type":"systemd","service_name":"fixture","default_port":5452}]"#,
    )
    .unwrap();
    fs::write(
        &auto_cfg,
        r#"{"fixture":{"sandbox_profile":"java","sandbox_rw_paths":["/var/lib/fixture"],"sandbox_service_units":["fixture.service"]}}"#,
    )
    .unwrap();

    let dropin_dir = root.join("etc/systemd/system/fixture.service.d");
    fs::create_dir_all(&dropin_dir).unwrap();
    let prior_dropin = "[Service]\n# prior-fixture-dropin\n";
    let canonical_dropin = dropin_dir.join("10-aetherflow-sandbox.conf");
    let legacy_dropin = dropin_dir.join("aetherflow-sandbox.conf");
    fs::write(&canonical_dropin, prior_dropin).unwrap();

    env::set_current_dir(&root).unwrap();
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_MASTER_USER", "admin");
    env::set_var("AETHERFLOW_MASTER_PASS", "test-master-secret");
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','sb-fail','install','installing','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();

    let script_name = "installpackage-sandbox-fixture";

    // 1. Failing legacy script must restore prior sandbox drop-in and remove newly created files
    executable(
        &scripts.join(script_name),
        "#!/bin/bash\necho failing-fixture-install\nexit 1\n",
    );
    let fail_req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        lifecycle_job_id: "sb-fail".into(),
        ..Default::default()
    };
    let output: String = tokio::time::timeout(
        Duration::from_secs(5),
        package_executor::execute_package_request_stream(fail_req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(output.contains("__RUNNER_EXIT_ERROR__:"), "{output}");
    assert_eq!(
        fs::read_to_string(&canonical_dropin).unwrap(),
        prior_dropin,
        "failed legacy install must restore prior 10-aetherflow-sandbox.conf"
    );
    assert!(
        !legacy_dropin.exists(),
        "failed legacy install must remove newly created companion drop-in"
    );
    assert!(
        fs::read_dir(&dropin_dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().contains(".bak-af.")),
        "rollback must not leave .bak-af backup files behind"
    );

    // 2. Succeeding legacy script must write sandbox drop-in and commit journal (no .bak-af left)
    conn.execute("DELETE FROM package_lifecycle_jobs", [])
        .unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','sb-ok','install','installing','now',?1,'[\"fixture.service\"]')", [&owner.id]).unwrap();
    executable(
        &scripts.join(script_name),
        "#!/bin/bash\necho ok-fixture-install\nexit 0\n",
    );
    let ok_req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        lifecycle_job_id: "sb-ok".into(),
        ..Default::default()
    };
    let output: String = tokio::time::timeout(
        Duration::from_secs(5),
        package_executor::execute_package_request_stream(ok_req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(!output.contains("__RUNNER_EXIT_ERROR__:"), "{output}");
    let updated = fs::read_to_string(&canonical_dropin).unwrap();
    assert!(updated.contains("ProtectSystem=strict"), "{updated}");
    assert!(
        fs::read_dir(&dropin_dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().contains(".bak-af.")),
        "committed install must remove .bak-af backup files"
    );

    drop((owner, conn));
    fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filebot_post_sandbox_restart_waits_for_delayed_listener_and_consumes_common_sh_record() {
    use futures::StreamExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let test = "lifecycle_tests::filebot_post_sandbox_restart_waits_for_delayed_listener_and_consumes_common_sh_record";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let common_sh = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("packages/common.sh");
    let config_dir = root.join("config");
    let scripts = root.join("packages/package/install");
    let fake_bin = root.join("fake-bin");
    let systemd_dir = root.join("etc/systemd/system");
    let install_dir = root.join("install");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&fake_bin).unwrap();
    fs::create_dir_all(&systemd_dir).unwrap();
    fs::create_dir_all(&install_dir).unwrap();

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"FileBot Fixture","description":"FileBot readiness fixture","lock_file":"/install/.filebot.lock","category":"Media","service_type":"systemd","service_name":"filebot","default_port":5452}]"#,
    )
    .unwrap();
    fs::write(
        &auto_cfg,
        r#"{"fixture":{"sandbox_profile":"java","sandbox_rw_paths":["/var/lib/filebot"],"sandbox_service_units":["filebot.service"]}}"#,
    )
    .unwrap();

    let restart_marker = root.join("try-restart.fired");
    let old_stopped_marker = root.join("old-listener.stopped");
    let systemctl_log = root.join("systemctl.log");
    executable(
        &fake_bin.join("systemctl"),
        &format!(
            "#!/bin/bash\nprintf '%s\\n' \"$*\" >> {:?}\ncase \"${{1:-}}\" in\n  is-active) exit 0 ;;\n  daemon-reload) exit 0 ;;\n  show)\n    printf 'LoadState=loaded\\nType=simple\\nActiveState=active\\nSubState=running\\nRemainAfterExit=no\\nResult=success\\n'\n    exit 0 ;;\n  try-restart)\n    touch {:?}\n    while [[ ! -f {:?} ]]; do sleep 0.01; done\n    exit 0 ;;\nesac\nexit 0\n",
            systemctl_log, restart_marker, old_stopped_marker
        ),
    );

    // Phase 1 listener runs during installpackage-filebot-fixture's wait_for_service_ready.
    // On try-restart, the old listener is dropped BEFORE try-restart returns 0 (matching real
    // systemd stopping the old PID synchronously), and the new listener binds only 320ms later.
    let initial_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = initial_listener.local_addr().unwrap().port();
    let post_restart_hits = std::sync::Arc::new(AtomicUsize::new(0));
    let post_restart_hits_task = post_restart_hits.clone();
    let restart_marker_task = restart_marker.clone();
    let old_stopped_marker_task = old_stopped_marker.clone();
    let server_task = tokio::spawn(async move {
        let mut listener = Some(initial_listener);
        let mut restarted = false;
        loop {
            if !restarted && restart_marker_task.exists() {
                restarted = true;
                // Drop old listener synchronously before letting try-restart return 0
                drop(listener.take());
                let _ = fs::write(&old_stopped_marker_task, "stopped");
                tokio::time::sleep(Duration::from_millis(320)).await;
                listener = Some(
                    tokio::net::TcpListener::bind(("127.0.0.1", port))
                        .await
                        .expect("rebind delayed filebot listener"),
                );
            }
            if let Some(ref l) = listener {
                tokio::select! {
                    accepted = l.accept() => {
                        if let Ok((mut sock, _)) = accepted {
                            if restarted {
                                post_restart_hits_task.fetch_add(1, Ordering::SeqCst);
                            }
                            tokio::spawn(async move {
                                let mut buf = [0u8; 1024];
                                let _ = sock.read(&mut buf).await;
                                let resp = b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"FileBot\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                                let _ = sock.write_all(resp).await;
                            });
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        }
    });

    let script_name = "installpackage-filebot-delay-fixture";
    executable(
        &scripts.join(script_name),
        &format!(
            "#!/bin/bash\nset -euo pipefail\nexport LOGFILE=/dev/null\nexport LOCK_DIR={:?}\nsource {:?}\nexport PATH={:?}:\"$PATH\"\ncat > {:?} <<'EOF'\n[Unit]\nDescription=FileBot Test\n[Service]\nType=simple\nExecStart=/bin/true\nEOF\nwait_for_service_ready filebot.service \"$AF_APP_PORT\" / 5\ntouch {:?}\n",
            install_dir,
            common_sh,
            fake_bin,
            systemd_dir.join("filebot.service"),
            install_dir.join(".filebot.lock"),
        ),
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::set_var("AETHERFLOW_TEST_LIVE_SANDBOX", "1");
    env::set_var("AETHERFLOW_TEST_READINESS_TIMEOUT_MS", "3000");
    env::set_var("AETHERFLOW_TEST_POLL_INTERVAL_MS", "30");
    env::set_var("AETHERFLOW_MASTER_USER", "admin");
    env::set_var("AETHERFLOW_MASTER_PASS", "test-master-secret");
    // Dead ambient proxy proves post-restart probe enforces no_proxy().
    env::set_var("HTTP_PROXY", "http://127.0.0.1:1");
    env::set_var("http_proxy", "http://127.0.0.1:1");

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','fb-delay','install','installing','now',?1,'[\"filebot.service\"]')", [&owner.id]).unwrap();

    let req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        app_port: i32::from(port),
        lifecycle_job_id: "fb-delay".into(),
        ..Default::default()
    };

    let output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_executor::execute_package_request_stream(req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();

    server_task.abort();
    assert!(!output.contains("__RUNNER_EXIT_ERROR__:"), "{output}");
    assert!(
        !output.contains("__AF_READINESS_PROBE__="),
        "internal readiness probe record must be consumed and not leaked to stream: {output}"
    );
    assert!(
        output.contains("Verified post-sandbox readiness for filebot.service")
            && output.contains("HTTP 401"),
        "expected post-sandbox HTTP 401 verification note: {output}"
    );
    assert!(
        restart_marker.exists(),
        "runner must have executed try-restart on changed filebot.service"
    );
    assert!(
        post_restart_hits.load(Ordering::SeqCst) >= 1,
        "runner must observe and probe the delayed listener after final try-restart"
    );
    let dropin_dir = systemd_dir.join("filebot.service.d");
    assert!(dropin_dir.join("10-aetherflow-sandbox.conf").exists());
    assert!(
        fs::read_dir(&dropin_dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().contains(".bak-af.")),
        "committed install must clean up .bak-af backups"
    );

    drop((owner, conn));
    fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filebot_post_sandbox_restart_fails_clearly_when_service_dies_and_restores_only_dropin() {
    use futures::StreamExt;
    let test = "lifecycle_tests::filebot_post_sandbox_restart_fails_clearly_when_service_dies_and_restores_only_dropin";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let common_sh = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("packages/common.sh");
    let config_dir = root.join("config");
    let scripts = root.join("packages/package/install");
    let fake_bin = root.join("fake-bin");
    let systemd_dir = root.join("etc/systemd/system");
    let install_dir = root.join("install");
    let dropin_dir = systemd_dir.join("filebot.service.d");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&fake_bin).unwrap();
    fs::create_dir_all(&dropin_dir).unwrap();
    fs::create_dir_all(&install_dir).unwrap();

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"FileBot Fixture","description":"FileBot readiness fixture","lock_file":"/install/.filebot.lock","category":"Media","service_type":"systemd","service_name":"filebot","default_port":5452}]"#,
    )
    .unwrap();
    fs::write(
        &auto_cfg,
        r#"{"fixture":{"sandbox_profile":"java","sandbox_rw_paths":["/var/lib/filebot"],"sandbox_service_units":["filebot.service"]}}"#,
    )
    .unwrap();

    let prior_dropin = "[Service]\n# prior-filebot-dropin\n";
    let canonical_dropin = dropin_dir.join("10-aetherflow-sandbox.conf");
    let companion_dropin = dropin_dir.join("aetherflow-sandbox.conf");
    fs::write(&canonical_dropin, prior_dropin).unwrap();

    let restart_marker = root.join("try-restart.fired");
    let systemctl_log = root.join("systemctl.log");
    executable(
        &fake_bin.join("systemctl"),
        &format!(
            "#!/bin/bash\nprintf '%s\\n' \"$*\" >> {:?}\ncase \"${{1:-}}\" in\n  is-active) exit 0 ;;\n  daemon-reload) exit 0 ;;\n  show)\n    if [[ -f {:?} ]]; then\n      printf 'LoadState=loaded\\nType=simple\\nActiveState=activating\\nSubState=auto-restart\\nRemainAfterExit=no\\nResult=exit-code\\n'\n    else\n      printf 'LoadState=loaded\\nType=simple\\nActiveState=active\\nSubState=running\\nRemainAfterExit=no\\nResult=success\\n'\n    fi\n    exit 0 ;;\n  try-restart)\n    touch {:?}\n    exit 0 ;;\nesac\nexit 0\n",
            systemctl_log, restart_marker, restart_marker
        ),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });

    let lock_file = install_dir.join(".filebot.lock");
    let script_name = "installpackage-filebot-die-fixture";
    executable(
        &scripts.join(script_name),
        &format!(
            "#!/bin/bash\nset -euo pipefail\nexport LOGFILE=/dev/null\nexport LOCK_DIR={:?}\nsource {:?}\nexport PATH={:?}:\"$PATH\"\ncat > {:?} <<'EOF'\n[Unit]\nDescription=FileBot Test\n[Service]\nType=simple\nExecStart=/bin/true\nEOF\nwait_for_service_ready filebot.service \"$AF_APP_PORT\" / 5\ntouch {:?}\n",
            install_dir,
            common_sh,
            fake_bin,
            systemd_dir.join("filebot.service"),
            lock_file,
        ),
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::set_var("AETHERFLOW_TEST_LIVE_SANDBOX", "1");
    env::set_var("AETHERFLOW_TEST_READINESS_TIMEOUT_MS", "1500");
    env::set_var("AETHERFLOW_TEST_POLL_INTERVAL_MS", "30");
    env::set_var("AETHERFLOW_MASTER_USER", "admin");
    env::set_var("AETHERFLOW_MASTER_PASS", "test-master-secret");

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','fb-die','install','installing','now',?1,'[\"filebot.service\"]')", [&owner.id]).unwrap();

    let req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        app_port: i32::from(port),
        lifecycle_job_id: "fb-die".into(),
        ..Default::default()
    };

    let output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_executor::execute_package_request_stream(req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();

    server_task.abort();
    assert!(
        output.contains("__RUNNER_EXIT_ERROR__:post-install sandbox failed:")
            && output.contains("crash-loop"),
        "dying service after final restart must fail clearly: {output}"
    );
    assert!(
        output.contains(
            "managed sandbox drop-in changes restored (package installer had already committed)"
        ),
        "must accurately report drop-in restoration without claiming package rollback: {output}"
    );
    assert!(
        !output.contains("incomplete rollback"),
        "clean drop-in restoration must not claim incomplete rollback: {output}"
    );
    assert_eq!(
        fs::read_to_string(&canonical_dropin).unwrap(),
        prior_dropin,
        "managed sandbox drop-in must be restored to prior content"
    );
    assert!(
        !companion_dropin.exists(),
        "newly created companion drop-in must be removed on restoration"
    );
    assert!(
        lock_file.exists(),
        "runner must not pretend to roll back installer-committed package state"
    );
    let calls = fs::read_to_string(&systemctl_log).unwrap();
    assert!(
        calls.lines().filter(|l| *l == "daemon-reload").count() >= 3,
        "expected daemon-reload pre-install, post-install, and on drop-in restoration: {calls}"
    );

    drop((owner, conn));
    fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filebot_post_sandbox_restart_fails_clearly_when_listener_never_becomes_ready() {
    use futures::StreamExt;
    let test = "lifecycle_tests::filebot_post_sandbox_restart_fails_clearly_when_listener_never_becomes_ready";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let common_sh = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("packages/common.sh");
    let config_dir = root.join("config");
    let scripts = root.join("packages/package/install");
    let fake_bin = root.join("fake-bin");
    let systemd_dir = root.join("etc/systemd/system");
    let install_dir = root.join("install");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&fake_bin).unwrap();
    fs::create_dir_all(&systemd_dir).unwrap();
    fs::create_dir_all(&install_dir).unwrap();

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"FileBot Fixture","description":"FileBot readiness fixture","lock_file":"/install/.filebot.lock","category":"Media","service_type":"systemd","service_name":"filebot","default_port":5452}]"#,
    )
    .unwrap();
    fs::write(
        &auto_cfg,
        r#"{"fixture":{"sandbox_profile":"java","sandbox_rw_paths":["/var/lib/filebot"],"sandbox_service_units":["filebot.service"]}}"#,
    )
    .unwrap();

    let restart_marker = root.join("try-restart.fired");
    let old_stopped_marker = root.join("old-listener.stopped");
    executable(
        &fake_bin.join("systemctl"),
        &format!(
            "#!/bin/bash\ncase \"${{1:-}}\" in\n  is-active) exit 0 ;;\n  daemon-reload) exit 0 ;;\n  show)\n    printf 'LoadState=loaded\\nType=simple\\nActiveState=active\\nSubState=running\\nRemainAfterExit=no\\nResult=success\\n'\n    exit 0 ;;\n  try-restart)\n    touch {:?}\n    while [[ ! -f {:?} ]]; do sleep 0.01; done\n    exit 0 ;;\nesac\nexit 0\n",
            restart_marker, old_stopped_marker
        ),
    );

    // Initial listener answers during install, then drops permanently BEFORE try-restart returns 0
    // so the service stays ActiveState=active/running but NEVER binds the listener again.
    let initial_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = initial_listener.local_addr().unwrap().port();
    let restart_marker_task = restart_marker.clone();
    let old_stopped_marker_task = old_stopped_marker.clone();
    let server_task = tokio::spawn(async move {
        let mut listener = Some(initial_listener);
        loop {
            if restart_marker_task.exists() {
                drop(listener.take());
                let _ = fs::write(&old_stopped_marker_task, "stopped");
                break;
            }
            if let Some(ref l) = listener {
                tokio::select! {
                    accepted = l.accept() => {
                        if let Ok((mut sock, _)) = accepted {
                            tokio::spawn(async move {
                                let mut buf = [0u8; 1024];
                                let _ = sock.read(&mut buf).await;
                                let _ = sock
                                    .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                            });
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        }
    });

    let script_name = "installpackage-filebot-hang-fixture";
    executable(
        &scripts.join(script_name),
        &format!(
            "#!/bin/bash\nset -euo pipefail\nexport LOGFILE=/dev/null\nexport LOCK_DIR={:?}\nsource {:?}\nexport PATH={:?}:\"$PATH\"\ncat > {:?} <<'EOF'\n[Unit]\nDescription=FileBot Test\n[Service]\nType=simple\nExecStart=/bin/true\nEOF\nwait_for_service_ready filebot.service \"$AF_APP_PORT\" / 5\ntouch {:?}\n",
            install_dir,
            common_sh,
            fake_bin,
            systemd_dir.join("filebot.service"),
            install_dir.join(".filebot.lock"),
        ),
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::set_var("AETHERFLOW_TEST_LIVE_SANDBOX", "1");
    env::set_var("AETHERFLOW_TEST_READINESS_TIMEOUT_MS", "450");
    env::set_var("AETHERFLOW_TEST_POLL_INTERVAL_MS", "30");
    env::set_var("AETHERFLOW_MASTER_USER", "admin");
    env::set_var("AETHERFLOW_MASTER_PASS", "test-master-secret");

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','fb-hang','install','installing','now',?1,'[\"filebot.service\"]')", [&owner.id]).unwrap();

    let req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        app_port: i32::from(port),
        lifecycle_job_id: "fb-hang".into(),
        ..Default::default()
    };

    let output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_executor::execute_package_request_stream(req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();

    server_task.abort();
    assert!(
        output.contains("__RUNNER_EXIT_ERROR__:post-install sandbox failed:")
            && output.contains("filebot.service did not become HTTP-ready within")
            && output.contains("HTTP probe failed")
            && !output.contains(&format!("http://127.0.0.1:{port}/")),
        "unready listener must report the failed probe without exposing its URL: {output}"
    );
    assert!(
        output.contains(
            "managed sandbox drop-in changes restored (package installer had already committed)"
        ),
        "{output}"
    );
    // Drop-in dir did not exist prior to install and must be cleaned up on restoration.
    assert!(!systemd_dir.join("filebot.service.d").exists());

    drop((owner, conn));
    fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_old_script_without_readiness_record_does_not_infer_http_from_port() {
    use futures::StreamExt;
    let test =
        "lifecycle_tests::legacy_old_script_without_readiness_record_does_not_infer_http_from_port";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let config_dir = root.join("config");
    let scripts = root.join("packages/package/install");
    let fake_bin = root.join("fake-bin");
    let systemd_dir = root.join("etc/systemd/system");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&fake_bin).unwrap();
    fs::create_dir_all(&systemd_dir).unwrap();

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"FileBot Fixture","description":"Old script fixture","lock_file":"/install/.filebot.lock","category":"Media","service_type":"systemd","service_name":"filebot","default_port":5452}]"#,
    )
    .unwrap();
    fs::write(
        &auto_cfg,
        r#"{"fixture":{"sandbox_profile":"java","sandbox_rw_paths":["/var/lib/filebot"],"sandbox_service_units":["filebot.service"]}}"#,
    )
    .unwrap();

    executable(
        &fake_bin.join("systemctl"),
        "#!/bin/bash\ncase \"${1:-}\" in\n  daemon-reload|try-restart) exit 0 ;;\n  show)\n    printf 'LoadState=loaded\\nType=simple\\nActiveState=active\\nSubState=running\\nRemainAfterExit=no\\nResult=success\\n'\n    exit 0 ;;\nesac\nexit 0\n",
    );

    // Pick a guaranteed-closed port to prove we do NOT infer HTTP from req.app_port/default_port.
    let closed_sock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed_sock.local_addr().unwrap().port();
    drop(closed_sock);

    // Old script: writes unit file and exits 0 WITHOUT calling wait_for_service_ready or emitting a record.
    let script_name = "installpackage-old-script-fixture";
    executable(
        &scripts.join(script_name),
        &format!(
            "#!/bin/bash\nset -euo pipefail\ncat > {:?} <<'EOF'\n[Unit]\nDescription=Legacy Old Script\n[Service]\nType=simple\nExecStart=/bin/true\nEOF\n",
            systemd_dir.join("filebot.service"),
        ),
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::set_var("AETHERFLOW_TEST_LIVE_SANDBOX", "1");
    env::set_var("AETHERFLOW_TEST_READINESS_TIMEOUT_MS", "500");
    env::set_var("AETHERFLOW_TEST_POLL_INTERVAL_MS", "25");
    env::set_var("AETHERFLOW_TEST_NON_HTTP_SETTLE_MS", "50");
    env::set_var("AETHERFLOW_MASTER_USER", "admin");
    env::set_var("AETHERFLOW_MASTER_PASS", "test-master-secret");

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    af_release::lifecycle::initialize_schema(&conn).unwrap();
    let owner = af_release::lifecycle::OwnerLease::create(&database).unwrap();
    conn.execute("INSERT INTO package_lifecycle_jobs(package_id,job_id,action,status,started_at,owner_id,service_units) VALUES ('fixture','old-script','install','installing','now',?1,'[\"filebot.service\"]')", [&owner.id]).unwrap();

    let req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "install".into(),
        script_name: script_name.into(),
        app_port: i32::from(closed_port),
        lifecycle_job_id: "old-script".into(),
        ..Default::default()
    };

    let output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_executor::execute_package_request_stream(req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();

    assert!(
        !output.contains("__RUNNER_EXIT_ERROR__:"),
        "old script without emitted record must use systemd check and not infer HTTP from port: {output}"
    );
    assert!(
        output.contains("Verified post-sandbox readiness for filebot.service (active/running)"),
        "{output}"
    );

    drop((owner, conn));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn coordinated_remove_cleans_managed_apache_vhosts_and_preserves_legacy_other_and_retained_ingress(
) {
    use futures::StreamExt;
    let test = "lifecycle_tests::coordinated_remove_cleans_managed_apache_vhosts_and_preserves_legacy_other_and_retained_ingress";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let config_dir = root.join("config");
    let remove_scripts = root.join("packages/package/remove");
    let fake_bin = root.join("fake-bin");
    let install_dir = root.join("install");
    let sites_avail = root.join("etc/apache2/sites-available");
    let sites_en = root.join("etc/apache2/sites-enabled");
    for dir in [
        &config_dir,
        &remove_scripts,
        &fake_bin,
        &install_dir,
        &sites_avail,
        &sites_en,
    ] {
        fs::create_dir_all(dir).unwrap();
    }

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"Fixture","description":"Remove vhost cleanup fixture","lock_file":"/install/.fixture.lock","category":"Media","service_type":"systemd","service_name":"fixture","default_port":18384}]"#,
    )
    .unwrap();
    fs::write(&auto_cfg, r#"{}"#).unwrap();

    executable(
        &fake_bin.join("systemctl"),
        "#!/bin/bash\ncase \"${1:-}\" in\n  is-active) printf 'inactive\\n'; exit 3 ;;\n  show) printf 'inactive\\n'; exit 0 ;;\nesac\nexit 0\n",
    );
    executable(
        &remove_scripts.join("removepackage-fixture"),
        &format!(
            "#!/bin/bash\nset -euo pipefail\nrm -f {:?}\necho removed-fixture\n",
            install_dir.join(".fixture.lock")
        ),
    );
    fs::write(install_dir.join(".fixture.lock"), "installed\n").unwrap();

    // Managed vhosts for fixture (regular files in sites-available + symlinks in sites-enabled)
    let managed_names = [
        "aetherflow-app-fixture.conf",
        "aetherflow-ext-fixture.conf",
        "aetherflow-ext-fixture-le-ssl.conf",
    ];
    for name in managed_names {
        fs::write(
            sites_avail.join(name),
            format!("<VirtualHost *:80>\n# {name}\n</VirtualHost>\n"),
        )
        .unwrap();
        std::os::unix::fs::symlink(format!("../sites-available/{name}"), sites_en.join(name))
            .unwrap();
    }

    // Legacy <app>.conf (must be preserved)
    let legacy_avail = sites_avail.join("fixture.conf");
    let legacy_en = sites_en.join("fixture.conf");
    fs::write(&legacy_avail, "# legacy fixture vhost\n").unwrap();
    std::os::unix::fs::symlink("../sites-available/fixture.conf", &legacy_en).unwrap();

    // Another app's managed vhosts (must be preserved)
    let other_avail = sites_avail.join("aetherflow-app-otherapp.conf");
    let other_en = sites_en.join("aetherflow-app-otherapp.conf");
    let other_ext_avail = sites_avail.join("aetherflow-ext-otherapp.conf");
    let other_ext_en = sites_en.join("aetherflow-ext-otherapp.conf");
    fs::write(&other_avail, "# otherapp internal\n").unwrap();
    fs::write(&other_ext_avail, "# otherapp external\n").unwrap();
    std::os::unix::fs::symlink("../sites-available/aetherflow-app-otherapp.conf", &other_en)
        .unwrap();
    std::os::unix::fs::symlink(
        "../sites-available/aetherflow-ext-otherapp.conf",
        &other_ext_en,
    )
    .unwrap();

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    {
        let conn = rusqlite::Connection::open(&database).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
            CREATE TABLE settings(id INTEGER PRIMARY KEY, base_domain TEXT);
            INSERT INTO settings VALUES(1, 'example.test');
            CREATE TABLE app_updates(package_name TEXT PRIMARY KEY);
            INSERT INTO app_updates VALUES('fixture');
            CREATE TABLE app_ingress_configs(app_name TEXT PRIMARY KEY, public_domain TEXT,
                external_access_enabled BOOLEAN, listen_port INTEGER, tls_enabled BOOLEAN,
                created_at TEXT, updated_at TEXT);
            INSERT INTO app_ingress_configs
                VALUES('fixture', 'fixture.example.test', 1, 18384, 1, 'now', 'now');",
        )
        .unwrap();
        af_release::lifecycle::initialize_schema(&conn).unwrap();
    }

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", fake_bin.join("systemctl"));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::remove_var("AETHERFLOW_APACHE_DIR");

    let req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "remove".into(),
        script_name: "removepackage-fixture".into(),
        delete_data: false,
        ..Default::default()
    };
    let output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_lifecycle::execute_coordinated_package_stream(req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(!output.contains("__RUNNER_EXIT_ERROR__:"), "{output}");
    let receipt_line = output
        .lines()
        .find_map(|line| line.strip_prefix(package_lifecycle::RECEIPT_MARKER))
        .unwrap_or_else(|| panic!("expected lifecycle receipt marker in output: {output}"));
    let receipt: package_lifecycle::LifecycleReceipt = serde_json::from_str(receipt_line).unwrap();
    assert_eq!(receipt.status, "completed", "{output}");

    // All 6 managed vhost paths for fixture must be removed
    for name in managed_names {
        assert!(
            fs::symlink_metadata(sites_avail.join(name)).is_err(),
            "sites-available/{name} must be removed on package remove"
        );
        assert!(
            fs::symlink_metadata(sites_en.join(name)).is_err(),
            "sites-enabled/{name} must be removed on package remove"
        );
    }

    // Legacy <app>.conf and otherapp vhosts must be preserved untouched
    assert_eq!(
        fs::read_to_string(&legacy_avail).unwrap(),
        "# legacy fixture vhost\n"
    );
    assert_eq!(
        fs::read_link(&legacy_en).unwrap(),
        PathBuf::from("../sites-available/fixture.conf")
    );
    assert_eq!(
        fs::read_to_string(&other_avail).unwrap(),
        "# otherapp internal\n"
    );
    assert_eq!(
        fs::read_link(&other_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-app-otherapp.conf")
    );
    assert_eq!(
        fs::read_to_string(&other_ext_avail).unwrap(),
        "# otherapp external\n"
    );
    assert_eq!(
        fs::read_link(&other_ext_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-ext-otherapp.conf")
    );

    // Non-purge remove must move ingress to retained_app_ingress_configs
    {
        let conn = rusqlite::Connection::open(&database).unwrap();
        let active_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM app_ingress_configs WHERE app_name='fixture'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active_count, 0, "app_ingress_configs row must be cleared");
        let retained_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM retained_app_ingress_configs WHERE app_name='fixture'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            retained_count, 1,
            "retained_app_ingress_configs must retain fixture ingress on non-purge remove"
        );
        let retained = af_db::load_lifecycle_ingress(&conn, "fixture")
            .unwrap()
            .expect("retained fixture ingress must load");
        assert_eq!(retained.public_domain, "fixture.example.test");
        assert_eq!(retained.listen_port, 18384);
        assert!(retained.tls_enabled);
    }

    // Dangling managed symlinks in sites-enabled (without sites-available targets) must also be removed
    let dangling_app = sites_en.join("aetherflow-app-fixture.conf");
    let dangling_ssl = sites_en.join("aetherflow-ext-fixture-le-ssl.conf");
    std::os::unix::fs::symlink(
        "../sites-available/aetherflow-app-fixture.conf",
        &dangling_app,
    )
    .unwrap();
    std::os::unix::fs::symlink(
        "../sites-available/aetherflow-ext-fixture-le-ssl.conf",
        &dangling_ssl,
    )
    .unwrap();
    assert!(fs::symlink_metadata(&dangling_app).is_ok());
    assert!(fs::symlink_metadata(&dangling_ssl).is_ok());

    let dangling_req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "remove".into(),
        script_name: "removepackage-fixture".into(),
        delete_data: false,
        ..Default::default()
    };
    let dangling_output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_lifecycle::execute_coordinated_package_stream(dangling_req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(
        !dangling_output.contains("__RUNNER_EXIT_ERROR__:"),
        "{dangling_output}"
    );
    let dangling_receipt_line = dangling_output
        .lines()
        .find_map(|line| line.strip_prefix(package_lifecycle::RECEIPT_MARKER))
        .unwrap_or_else(|| panic!("expected lifecycle receipt marker: {dangling_output}"));
    let dangling_receipt: package_lifecycle::LifecycleReceipt =
        serde_json::from_str(dangling_receipt_line).unwrap();
    assert_eq!(dangling_receipt.status, "completed", "{dangling_output}");
    assert!(
        fs::symlink_metadata(&dangling_app).is_err(),
        "dangling aetherflow-app symlink must be removed"
    );
    assert!(
        fs::symlink_metadata(&dangling_ssl).is_err(),
        "dangling aetherflow-ext-le-ssl symlink must be removed"
    );
    assert!(
        fs::symlink_metadata(&legacy_en).is_ok() && fs::symlink_metadata(&other_en).is_ok(),
        "legacy and otherapp vhosts must remain intact after dangling cleanup"
    );

    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn coordinated_update_with_managed_sites_enabled_symlinks_succeeds_and_rollback_restores_symlink_target(
) {
    use futures::StreamExt;
    let test = "lifecycle_tests::coordinated_update_with_managed_sites_enabled_symlinks_succeeds_and_rollback_restores_symlink_target";
    if subprocess(test) {
        return;
    }

    let root = fixture_root();
    let config_dir = root.join("config");
    let update_scripts = root.join("packages/package/update");
    let fake_bin = root.join("fake-bin");
    let install_dir = root.join("install");
    let opt_fixture = root.join("opt/fixture");
    let var_fixture = root.join("var/lib/fixture");
    let sites_avail = root.join("etc/apache2/sites-available");
    let sites_en = root.join("etc/apache2/sites-enabled");
    for dir in [
        &config_dir,
        &update_scripts,
        &fake_bin,
        &install_dir,
        &opt_fixture,
        &var_fixture,
        &sites_avail,
        &sites_en,
    ] {
        fs::create_dir_all(dir).unwrap();
    }

    let pkgs_cfg = config_dir.join("packages.json");
    let auto_cfg = config_dir.join("package_automation.json");
    fs::write(
        &pkgs_cfg,
        r#"[{"name":"fixture","label":"Fixture","description":"Update symlink fixture","lock_file":"/install/.fixture.lock","category":"Media","service_type":"systemd","service_name":"fixture","default_port":18384}]"#,
    )
    .unwrap();
    fs::write(&auto_cfg, r#"{}"#).unwrap();

    // Pre-existing installed state, systemd unit, version receipt, and executable runtime evidence
    fs::write(install_dir.join(".fixture.lock"), "installed\n").unwrap();
    let systemd_dir = root.join("etc/systemd/system");
    fs::create_dir_all(&systemd_dir).unwrap();
    fs::write(
        systemd_dir.join("fixture.service"),
        "[Unit]\nDescription=Fixture Service\n[Service]\nExecStart=/opt/fixture/fixture --port 18384\n",
    )
    .unwrap();
    let version_file = var_fixture.join(".af-version");
    fs::write(&version_file, "1.0.0\n").unwrap();
    executable(&opt_fixture.join("fixture"), "#!/bin/sh\necho 1.0.0\n");

    // Pre-existing managed Apache vhosts with sites-enabled symlinks
    let app_avail = sites_avail.join("aetherflow-app-fixture.conf");
    let app_en = sites_en.join("aetherflow-app-fixture.conf");
    let ext_avail = sites_avail.join("aetherflow-ext-fixture.conf");
    let ext_en = sites_en.join("aetherflow-ext-fixture.conf");
    fs::write(
        &app_avail,
        "<VirtualHost *:80>\n    ServerName fixture.aether.local\n    ProxyPass / http://127.0.0.1:18384/\n    ProxyPassReverse / http://127.0.0.1:18384/\n</VirtualHost>\n",
    )
    .unwrap();
    fs::write(
        &ext_avail,
        "<VirtualHost *:80>\n    ServerName fixture.example.test\n    ProxyPass / http://127.0.0.1:18384/\n    ProxyPassReverse / http://127.0.0.1:18384/\n</VirtualHost>\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("../sites-available/aetherflow-app-fixture.conf", &app_en).unwrap();
    std::os::unix::fs::symlink("../sites-available/aetherflow-ext-fixture.conf", &ext_en).unwrap();

    // Stateful fake systemctl tracking active/inactive across stop & start
    let svc_state = root.join("svc-state");
    fs::write(&svc_state, "active\n").unwrap();
    executable(
        &fake_bin.join("systemctl"),
        &format!(
            "#!/bin/bash\nSTATE_FILE={:?}\ncase \"${{1:-}}\" in\n  stop)\n    printf 'inactive\\n' > \"$STATE_FILE\"\n    exit 0 ;;\n  start|restart)\n    printf 'active\\n' > \"$STATE_FILE\"\n    exit 0 ;;\n  is-active)\n    st=$(cat \"$STATE_FILE\" 2>/dev/null || printf 'inactive')\n    printf '%s\\n' \"$st\"\n    [ \"$st\" = \"active\" ] && exit 0 || exit 3 ;;\n  show)\n    st=$(cat \"$STATE_FILE\" 2>/dev/null || printf 'inactive')\n    printf '%s\\n' \"$st\"\n    exit 0 ;;\nesac\nexit 0\n",
            svc_state
        ),
    );

    let cfg = af_release::ReleaseConfig::for_root(&root);
    let database = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    {
        let conn = rusqlite::Connection::open(&database).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
            CREATE TABLE settings(id INTEGER PRIMARY KEY, base_domain TEXT);
            INSERT INTO settings VALUES(1, 'example.test');
            CREATE TABLE app_updates(package_name TEXT PRIMARY KEY);
            INSERT INTO app_updates VALUES('fixture');
            CREATE TABLE app_ingress_configs(app_name TEXT PRIMARY KEY, public_domain TEXT,
                external_access_enabled BOOLEAN, listen_port INTEGER, tls_enabled BOOLEAN,
                created_at TEXT, updated_at TEXT);
            INSERT INTO app_ingress_configs
                VALUES('fixture', 'fixture.example.test', 1, 18384, 0, 'now', 'now');",
        )
        .unwrap();
        af_release::lifecycle::initialize_schema(&conn).unwrap();
    }

    let orig_path = env::var("PATH").unwrap_or_default();
    env::set_current_dir(&root).unwrap();
    env::set_var("PATH", format!("{}:{orig_path}", fake_bin.display()));
    env::set_var("AETHERFLOW_SYSTEMCTL_BIN", fake_bin.join("systemctl"));
    env::set_var("AETHERFLOW_PACKAGES_CONFIG", &pkgs_cfg);
    env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &auto_cfg);
    env::set_var("AETHERFLOW_FORCE_BASH_PACKAGES", "1");
    env::remove_var("AETHERFLOW_APACHE_DIR");

    // 1. Successful update with pre-existing managed sites-enabled symlinks
    let update_script = update_scripts.join("updatepackage-fixture");
    executable(
        &update_script,
        &format!(
            "#!/bin/bash\nset -euo pipefail\nprintf '2.0.0\\n' > {:?}\necho updated-fixture\n",
            version_file
        ),
    );
    let ok_req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "update".into(),
        script_name: "updatepackage-fixture".into(),
        expected_target_version: Some("2.0.0".into()),
        ..Default::default()
    };
    let ok_output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_lifecycle::execute_coordinated_package_stream(ok_req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(!ok_output.contains("__RUNNER_EXIT_ERROR__:"), "{ok_output}");
    let ok_receipt_line = ok_output
        .lines()
        .find_map(|line| line.strip_prefix(package_lifecycle::RECEIPT_MARKER))
        .unwrap_or_else(|| panic!("expected lifecycle receipt marker: {ok_output}"));
    let ok_receipt: package_lifecycle::LifecycleReceipt =
        serde_json::from_str(ok_receipt_line).unwrap();
    assert_eq!(ok_receipt.status, "completed", "{ok_output}");
    assert_eq!(fs::read_to_string(&version_file).unwrap().trim(), "2.0.0");
    assert_eq!(
        fs::read_link(&app_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-app-fixture.conf")
    );
    assert_eq!(
        fs::read_link(&ext_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-ext-fixture.conf")
    );

    // 2. Failing update mutates sites-available and clobbers/deletes sites-enabled symlinks ->
    //    rollback must restore original sites-available content and exact symlink targets!
    let pre_fail_app_body = fs::read_to_string(&app_avail).unwrap();
    let pre_fail_ext_body = fs::read_to_string(&ext_avail).unwrap();
    executable(
        &update_script,
        &format!(
            "#!/bin/bash\nset -euo pipefail\nprintf '# CORRUPTED APP VHOST\\n' > {:?}\nrm -f {:?}\nprintf '# CLOBBERED REGULAR FILE\\n' > {:?}\nrm -f {:?}\nprintf '3.0.0-broken\\n' > {:?}\nexit 1\n",
            app_avail, app_en, app_en, ext_en, version_file
        ),
    );
    let fail_req = PackageRunnerRequest {
        package_id: "fixture".into(),
        action: "update".into(),
        script_name: "updatepackage-fixture".into(),
        expected_target_version: Some("3.0.0".into()),
        ..Default::default()
    };
    let fail_output: String = tokio::time::timeout(
        Duration::from_secs(10),
        package_lifecycle::execute_coordinated_package_stream(fail_req).collect::<Vec<_>>(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(Result::unwrap)
    .collect();
    assert!(
        !fail_output.contains("__RUNNER_EXIT_ERROR__:"),
        "failing update should emit failed LifecycleReceipt rather than transport error: {fail_output}"
    );
    let fail_receipt_line = fail_output
        .lines()
        .find_map(|line| line.strip_prefix(package_lifecycle::RECEIPT_MARKER))
        .unwrap_or_else(|| panic!("expected lifecycle receipt marker: {fail_output}"));
    let fail_receipt: package_lifecycle::LifecycleReceipt =
        serde_json::from_str(fail_receipt_line).unwrap();
    assert_eq!(fail_receipt.status, "failed", "{fail_output}");

    // Verify rollback restored exact prior vhost bodies, symlink types/targets, and version receipt
    assert_eq!(
        fs::read_to_string(&app_avail).unwrap(),
        pre_fail_app_body,
        "rollback must restore pre-op sites-available/aetherflow-app-fixture.conf"
    );
    assert_eq!(
        fs::read_to_string(&ext_avail).unwrap(),
        pre_fail_ext_body,
        "rollback must restore pre-op sites-available/aetherflow-ext-fixture.conf"
    );
    assert!(
        fs::symlink_metadata(&app_en)
            .unwrap()
            .file_type()
            .is_symlink(),
        "rollback must restore sites-enabled/aetherflow-app-fixture.conf as a symlink"
    );
    assert_eq!(
        fs::read_link(&app_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-app-fixture.conf")
    );
    assert!(
        fs::symlink_metadata(&ext_en)
            .unwrap()
            .file_type()
            .is_symlink(),
        "rollback must restore deleted sites-enabled/aetherflow-ext-fixture.conf as a symlink"
    );
    assert_eq!(
        fs::read_link(&ext_en).unwrap(),
        PathBuf::from("../sites-available/aetherflow-ext-fixture.conf")
    );
    assert_eq!(
        fs::read_to_string(&version_file).unwrap().trim(),
        "2.0.0",
        "rollback must restore pre-op .af-version"
    );

    fs::remove_dir_all(root).unwrap();
}
