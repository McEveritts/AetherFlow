use super::*;

#[test]
fn real_http_registry_and_direct_runner_reject_shared_companion_owners() {
    let name =
        "package_jobs::tests::real_http_registry_and_direct_runner_reject_shared_companion_owners";
    if isolated_recovery_test(name) {
        return;
    }
    let (root, path) = recovery_fixture();
    initialize_package_jobs(Connection::open(&path).unwrap()).unwrap();
    let mut http = job("http-nextcloud");
    http.package_id = "nextcloud".into();
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    assert!(try_start_package_job(http));
    let mut http_remove = job("http-rutorrent");
    http_remove.package_id = "rutorrent".into();
    assert!(!try_start_package_job(http_remove.clone()));
    drop(admission);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        use futures::StreamExt;
        let request = af_models::PackageRunnerRequest {
            action: "update".into(),
            package_id: "organizr".into(),
            script_name: "updatepackage-organizr".into(),
            ..Default::default()
        };
        let stream = af_runner::package_lifecycle::execute_coordinated_package_stream(request);
        tokio::pin!(stream);
        let mut rejected = false;
        while let Some(line) = stream.next().await {
            rejected |= line.unwrap().starts_with("__RUNNER_EXIT_ERROR__:");
        }
        assert!(rejected);
    });
    let mut conn = Connection::open(&path).unwrap();
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM package_lifecycle_jobs", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(af_release::lifecycle::check_package_reservation(
        &conn,
        "rutorrent",
        &af_runner::package_lifecycle::package_service_units("rutorrent").unwrap(),
        "http-nextcloud",
        Some("update")
    )
    .is_err());
    assert!(finish_package_job("nextcloud", "update", true, "done", "http-nextcloud").is_some());
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    let direct = af_release::lifecycle::admit_job(
        &mut conn,
        "organizr",
        "direct-organizr",
        "remove",
        "now",
        &af_runner::package_lifecycle::package_service_units("organizr").unwrap(),
    )
    .unwrap();
    assert!(!try_start_package_job(http_remove.clone()));
    drop(admission);
    assert_eq!(
        package_job_snapshot().unwrap().active["organizr"].job_id,
        "direct-organizr"
    );
    drop(direct);
    reconcile_package_jobs().unwrap();
    assert_eq!(
        package_job_snapshot().unwrap().outcomes["organizr"].status,
        "interrupted"
    );
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    assert!(try_start_package_job(http_remove));
    drop(admission);
    finish_package_job("rutorrent", "update", true, "done", "http-rutorrent").unwrap();
    std::fs::write(root.join("packages.json"), b"not-json").unwrap();
    assert!(!try_start_package_job(job("catalog-unavailable")));
    assert!(af_runner::package_lifecycle::package_service_units("nextcloud").is_err());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

fn isolated_recovery_test(name: &str) -> bool {
    if std::env::var("AF_RECOVERY_TEST_CHILD").as_deref() == Ok(name) {
        return false;
    }
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("AF_RECOVERY_TEST_CHILD", name)
        .status()
        .unwrap()
        .success());
    true
}

fn recovery_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("af-recovery-{}", uuid::Uuid::new_v4()));
    std::env::set_var("AETHERFLOW_FS_ROOT", &root);
    std::env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let path = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut packages: Vec<af_models::Package> =
        serde_json::from_str(include_str!("../../../../../config/packages.json")).unwrap();
    packages.push(af_models::Package {
        name: "fixture".into(),
        service_name: "fixture".into(),
        ..Default::default()
    });
    let catalog = root.join("packages.json");
    std::fs::write(&catalog, serde_json::to_vec(&packages).unwrap()).unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", catalog);
    (root, path)
}

fn lock_holder(path: &Path) -> std::process::Child {
    use std::io::BufRead;
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import fcntl,sys; lock=open(sys.argv[1], 'r'); fcntl.flock(lock, fcntl.LOCK_EX); print('locked', flush=True); sys.stdin.readline()"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "locked");
    child
}

#[test]
fn recovery_tick_waits_for_owner_and_maintenance_child_then_allows_retry() {
    use std::io::Write;
    let name = "package_jobs::tests::recovery_tick_waits_for_owner_and_maintenance_child_then_allows_retry";
    if isolated_recovery_test(name) {
        return;
    }
    let (root, path) = recovery_fixture();
    let mut original = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
    assert!(original.start(job("dead-owner-job")).unwrap());
    let lease = original.leases.remove("fixture").unwrap();
    let owner_path = path.with_extension("lifecycle-owners").join(&lease.id);
    drop((lease, original));
    let mut owner = lock_holder(&owner_path);
    initialize_package_jobs(Connection::open(&path).unwrap()).unwrap();
    reconcile_package_jobs().unwrap();
    assert_eq!(
        package_job_snapshot().unwrap().active["fixture"].job_id,
        "dead-owner-job"
    );
    assert!(!try_start_package_job(job("must-not-steal-owner")));
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let maintenance_path = af_release::ensure_interoperable_maintenance_lock_file(&cfg).unwrap();
    let mut child = lock_holder(&maintenance_path);
    initialize_package_jobs(Connection::open(&path).unwrap()).unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    reconcile_package_jobs().unwrap();
    assert_eq!(
        package_job_snapshot().unwrap().active["fixture"].status,
        "updating"
    );
    assert!(af_runner::acquire_lifecycle_admission_lock(Some(&root)).is_err());
    child.stdin.take().unwrap().write_all(b"release\n").unwrap();
    assert!(child.wait().unwrap().success());
    let changes = Connection::open(&path).unwrap();
    changes.pragma_update(None, "query_only", true).unwrap();
    assert_eq!(
        package_job_snapshot().unwrap().active["fixture"].status,
        "updating"
    );
    reconcile_package_jobs().unwrap();
    let snapshot = package_job_snapshot().unwrap();
    assert!(snapshot.active.is_empty());
    assert_eq!(snapshot.outcomes["fixture"].status, "interrupted");
    assert_eq!(snapshot.outcomes["fixture"].job_id, "dead-owner-job");
    assert!(finish_package_job("fixture", "update", true, "late", "dead-owner-job").is_none());
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    assert!(try_start_package_job(job("retry-after-recovery")));
    drop(admission);
    assert_eq!(
        package_job_snapshot().unwrap().active["fixture"].job_id,
        "retry-after-recovery"
    );
    assert!(finish_package_job(
        "fixture",
        "remove",
        true,
        "wrong-action",
        "retry-after-recovery"
    )
    .is_none());
    finish_package_job("fixture", "update", true, "done", "retry-after-recovery").unwrap();
    drop(changes);
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn job(id: &str) -> PackageJobInfo {
    PackageJobInfo {
        job_id: id.into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 5,
        last_line: "credential-do-not-persist".into(),
        started_at: id.into(),
        expected_target_version: None,
    }
}
#[test]
fn restart_retains_failure_and_interrupts_unconfirmed_work_without_persisting_output() {
    let name = "package_jobs::tests::restart_retains_failure_and_interrupts_unconfirmed_work_without_persisting_output";
    if isolated_recovery_test(name) {
        return;
    }
    let (root, path) = recovery_fixture();
    {
        let mut store = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
        assert!(store.start(job("first")).unwrap());
        assert!(!store.start(job("duplicate")).unwrap());
        store
            .finish("fixture", "update", false, "secret-output", "first")
            .unwrap();
    }
    {
        let mut store = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
        assert_eq!(store.outcomes["fixture"].status, "failed");
        assert!(!store.outcomes["fixture"].message.contains("secret-output"));
        assert!(store.start(job("second")).unwrap());
        assert!(store
            .finish("fixture", "update", true, "late", "first")
            .unwrap()
            .is_none());
    }
    {
        let mut store = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
        assert_eq!(store.outcomes["fixture"].status, "interrupted");
        assert_eq!(store.outcomes["fixture"].job_id, "second");
        assert!(store
            .finish("fixture", "update", true, "late", "second")
            .unwrap()
            .is_none());
        assert!(store.start(job("third")).unwrap());
        store
            .finish("fixture", "update", true, "done", "third")
            .unwrap();
        assert!(store
            .finish("fixture", "update", false, "stale", "first")
            .unwrap()
            .is_none());
    }
    let store = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
    assert_eq!(store.outcomes["fixture"].status, "completed");
    assert_eq!(store.outcomes["fixture"].job_id, "third");
    let raw = std::fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("credential-do-not-persist"));
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unknown_durable_state_cannot_be_replaced_by_new_admission() {
    let name = "package_jobs::tests::unknown_durable_state_cannot_be_replaced_by_new_admission";
    if isolated_recovery_test(name) {
        return;
    }
    let (root, path) = recovery_fixture();
    let mut registry = JobRegistry::open(Connection::open(&path).unwrap(), true).unwrap();
    assert!(registry.start(job("original")).unwrap());
    registry.db.as_ref().unwrap().execute(
        "UPDATE package_lifecycle_jobs SET status='unknown-worker-phase' WHERE package_id='fixture'", [],
    ).unwrap();
    registry.leases.clear();
    assert!(!registry.start(job("replacement")).unwrap());
    assert_eq!(registry.active["fixture"].job_id, "original");
    assert_eq!(registry.active["fixture"].status, "unknown-worker-phase");
    assert!(registry
        .finish("fixture", "update", true, "late", "original")
        .is_err());
    let status: String = registry
        .db
        .as_ref()
        .unwrap()
        .query_row(
            "SELECT status FROM package_lifecycle_jobs WHERE package_id='fixture'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "unknown-worker-phase");
    drop(registry);
    std::fs::remove_dir_all(root).unwrap();
}
