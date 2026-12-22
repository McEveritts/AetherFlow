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
