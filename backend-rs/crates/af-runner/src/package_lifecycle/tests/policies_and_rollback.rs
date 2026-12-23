use super::*;

#[tokio::test]
async fn failed_reinstall_verified_recovery_vs_incomplete_fresh_and_remove_receipts() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, path, conn, mut package) = fixture();
    package.lock_file = "/install/.syncthing.lock".into();
    let lock_path = root.join("install/.syncthing.lock");
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    std::fs::write(&lock_path, "installed\n").unwrap();
    let version_path = root.join("var/lib/syncthing/.af-version");
    std::fs::create_dir_all(version_path.parent().unwrap()).unwrap();
    std::fs::write(&version_path, "1.28.0\n").unwrap();
    let vhost_dir = root.join("etc/apache2/sites-available");
    std::fs::create_dir_all(&vhost_dir).unwrap();
    let vhost_path = vhost_dir.join("aetherflow-ext-syncthing.conf");
    std::fs::write(&vhost_path, "# prior vhost\n").unwrap();

    let read_recovery = |c: &Connection| -> (String, String, String) {
        c.query_row(
            "SELECT status, failure_category, recovery_state FROM package_lifecycle_jobs WHERE package_id='syncthing'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    };

    let (sender, _receiver) = mpsc::channel(32);

    // 1. Failed reinstall with complete restoration of runtime/lock/receipt/vhost and service.
    let backend_complete = FakeBackend {
        fail_script: true,
        ..Default::default()
    };
    let mut op1 = CoordinatedOperation::admit(
        conn,
        request("reinstall"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    let r1 = op1.execute(&backend_complete, &sender).await.unwrap();
    assert_eq!(r1.status, "failed");
    assert_eq!(
        read_recovery(&op1.conn),
        (
            "failed".into(),
            "installer".into(),
            lifecycle::RECOVERY_STATE_PRIOR_VERIFIED.into()
        )
    );
    assert!(lock_path.is_file());
    assert_eq!(
        std::fs::read_to_string(&vhost_path).unwrap(),
        "# prior vhost\n"
    );
    drop(op1);

    // 2. Failed reinstall with incomplete rollback must NOT record verified recovery.
    let backend_incomplete = FakeBackend {
        script_error_message: Some("script failed; incomplete rollback: partial files".into()),
        ..Default::default()
    };
    let mut op2 = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        request("reinstall"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    let r2 = op2.execute(&backend_incomplete, &sender).await.unwrap();
    assert_eq!(r2.status, "failed");
    assert_eq!(read_recovery(&op2.conn).2, "");
    drop(op2);

    // 3. Failed reinstall where service restart fails after rollback must NOT record verified recovery.
    let backend_restore_fail = FakeBackend {
        fail_script: true,
        fail_restore: true,
        ..Default::default()
    };
    let mut op3 = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        request("reinstall"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    let r3 = op3.execute(&backend_restore_fail, &sender).await.unwrap();
    assert_eq!(r3.status, "failed");
    assert_eq!(read_recovery(&op3.conn).2, "");
    drop(op3);

    // 4. Failed remove must NEVER record verified recovery.
    let mut op4 = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        request("remove"),
        package.clone(),
        vec!["syncthing".into()],
    )
    .unwrap();
    let r4 = op4.execute(&backend_complete, &sender).await.unwrap();
    assert_eq!(r4.status, "failed");
    assert_eq!(read_recovery(&op4.conn).2, "");
    drop(op4);

    // 5. Failed fresh install (not previously installed) must NEVER record verified recovery.
    std::fs::remove_file(&lock_path).unwrap();
    let mut op5 = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        request("install"),
        package,
        vec!["syncthing".into()],
    )
    .unwrap();
    let r5 = op5.execute(&backend_complete, &sender).await.unwrap();
    assert_eq!(r5.status, "failed");
    assert_eq!(read_recovery(&op5.conn).2, "");
    drop(op5);

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn coordinated_remove_persists_retention_state_and_explicit_purge_clears_retained_ingress() {
    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let (root, path, conn, mut package) = fixture();
    package.name = "rclone".into();
    package.service_name = "rclone".into();
    package.lock_file = "/install/.rclone.lock".into();
    package.default_port = 5572;
    conn.execute(
        "INSERT INTO app_ingress_configs (app_name, public_domain, external_access_enabled, listen_port, tls_enabled, created_at, updated_at)
         VALUES ('rclone', 'rclone.example.test', 1, 5572, 1, '2026-11-22T00:00:00Z', '2026-11-22T00:00:00Z')",
        [],
    )
    .unwrap();
    let (sender, _rx) = mpsc::channel(32);
    let backend = FakeBackend::default();

    // 1. Retained remove (delete_data=false) persists retention_state='retained' and moves
    //    ingress config into retained_app_ingress_configs.
    let mut op_retain = CoordinatedOperation::admit(
        conn,
        PackageRunnerRequest {
            action: "remove".into(),
            package_id: "rclone".into(),
            script_name: "removepackage-rclone".into(),
            delete_data: false,
            ..Default::default()
        },
        package.clone(),
        vec!["rclone".into()],
    )
    .unwrap();
    let rec_retain = op_retain.execute(&backend, &sender).await.unwrap();
    assert_eq!(rec_retain.status, "completed");
    let after_retain = lifecycle::query_package_retention_history(&op_retain.conn, "rclone")
        .unwrap()
        .expect("retained remove record");
    assert_eq!(
        after_retain.retention_state,
        lifecycle::RETENTION_STATE_RETAINED
    );
    let retained_count: i64 = op_retain
        .conn
        .query_row(
            "SELECT COUNT(*) FROM retained_app_ingress_configs WHERE app_name='rclone'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained_count, 1);

    let insp = crate::inspect_package_purge_state_with_conn(
        "rclone",
        Some("/install/.rclone.lock"),
        Some(&root),
        Some(&op_retain.conn),
    )
    .unwrap();
    assert_eq!(
        insp.eligibility,
        crate::PackagePurgeEligibility::RetainedProven
    );
    drop(op_retain);

    // 2. Explicit purge (delete_data=true) persists retention_state='purged' and clears
    //    retained_app_ingress_configs, leaving eligibility NotPresent.
    let mut op_purge = CoordinatedOperation::admit(
        Connection::open(&path).unwrap(),
        PackageRunnerRequest {
            action: "remove".into(),
            package_id: "rclone".into(),
            script_name: "removepackage-rclone".into(),
            delete_data: true,
            ..Default::default()
        },
        package,
        vec!["rclone".into()],
    )
    .unwrap();
    let rec_purge = op_purge.execute(&backend, &sender).await.unwrap();
    assert_eq!(rec_purge.status, "completed");
    let after_purge = lifecycle::query_package_retention_history(&op_purge.conn, "rclone")
        .unwrap()
        .expect("purged remove record");
    assert_eq!(
        after_purge.retention_state,
        lifecycle::RETENTION_STATE_PURGED
    );
    let retained_count_after: i64 = op_purge
        .conn
        .query_row(
            "SELECT COUNT(*) FROM retained_app_ingress_configs WHERE app_name='rclone'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(retained_count_after, 0);

    let insp_after = crate::inspect_package_purge_state_with_conn(
        "rclone",
        Some("/install/.rclone.lock"),
        Some(&root),
        Some(&op_purge.conn),
    )
    .unwrap();
    assert_eq!(
        insp_after.eligibility,
        crate::PackagePurgeEligibility::NotPresent
    );
    drop(op_purge);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn gitlab_rollback_never_restores_files_the_migrated_database_depends_on() {
    let env_cfg = crate::PackageExecutionEnv {
        fs_root: None,
        ..Default::default()
    };
    let targets = crate::package_lifecycle::runtime_targets::candidate_runtime_targets(
        "gitlab",
        &["gitlab".into()],
        &env_cfg,
    );
    let has = |path: &str| {
        targets
            .iter()
            .any(|(target, _)| target == std::path::Path::new(path))
    };
    assert!(has("/var/lib/gitlab"));
    assert!(has("/usr/lib/systemd/system/gitlab-runsvdir.service"));
    for (target, _) in &targets {
        for owned in ["/opt/gitlab", "/etc/gitlab", "/var/opt/gitlab"] {
            assert!(!target.starts_with(owned), "{}", target.display());
        }
    }
}
