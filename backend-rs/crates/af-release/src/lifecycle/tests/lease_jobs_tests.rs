use super::super::lease::{lease_path, retire_finished_owners};
use super::super::*;
use super::{admission, fixture, insert, state};
use crate::{ReleaseCommand, ReleaseLockGuard};
use rusqlite::Connection;
use std::fs::OpenOptions;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn terminal_cleanup_preserves_live_and_successor_owner_identities() {
    let (root, _, database, mut conn) = fixture();
    let lease = admit_job(&mut conn, "fixture", "first", "update", "now", &[]).unwrap();
    let first_path = lease_path(&database, &lease.id).unwrap();
    finish_job(&conn, "fixture", "first", "update", true, "").unwrap();
    reconcile_jobs(&conn, &database).unwrap();
    assert!(owner_is_alive(&database, &lease.id).unwrap());
    let successor = admit_job(&mut conn, "fixture", "second", "remove", "later", &[]).unwrap();
    let successor_path = lease_path(&database, &successor.id).unwrap();
    assert_ne!(lease.id, successor.id);
    drop(lease);
    assert!(!first_path.exists());
    assert!(owner_is_alive(&database, &successor.id).unwrap());
    for (package, job, action) in [
        ("fixture", "first", "update"),
        ("other", "second", "remove"),
        ("fixture", "second", "update"),
    ] {
        assert!(finish_job(&conn, package, job, action, true, "").is_err());
    }
    let identity: (String, String, String, String) = conn
        .query_row(
            "SELECT job_id,action,status,owner_id FROM package_lifecycle_jobs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        identity,
        (
            "second".into(),
            "remove".into(),
            "uninstalling".into(),
            successor.id.clone()
        )
    );
    drop(successor);
    assert!(successor_path.exists());
    reconcile_jobs(&conn, &database).unwrap();
    assert_eq!(state(&conn), "interrupted");
    assert!(!successor_path.exists());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn uncommitted_receipts_never_remove_recovery_evidence() {
    let (root, _, database, conn) = fixture();
    let lease = OwnerLease::create(&database).unwrap();
    insert(&conn, &lease.id);
    let path = lease_path(&database, &lease.id).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    finish_job(&conn, "fixture", "job", "update", true, "").unwrap();
    drop(lease);
    retire_finished_owners(&conn, &database).unwrap();
    assert!(path.exists());
    conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(state(&conn), "updating");
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    reconcile_jobs(&conn, &database).unwrap();
    assert_eq!(state(&conn), "interrupted");
    assert!(path.exists());
    conn.execute_batch("ROLLBACK").unwrap();
    assert_eq!(state(&conn), "updating");
    reconcile_jobs(&conn, &database).unwrap();
    assert_eq!(state(&conn), "interrupted");
    assert!(!path.exists());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(unix)]
fn link_substitutions_never_unlink_executor_locks_or_owner_evidence() {
    use std::os::unix::fs::{symlink, MetadataExt};

    for hard_link in [false, true] {
        let (root, _, database, conn) = fixture();
        let lease = OwnerLease::create(&database).unwrap();
        insert(&conn, &lease.id);
        let path = lease_path(&database, &lease.id).unwrap();
        let evidence = root.join("original-owner");
        std::fs::rename(&path, &evidence).unwrap();
        let executor_path = root.join("package-executor.lock");
        let executor = ReleaseLockGuard::acquire(&executor_path, Duration::ZERO).unwrap();
        let executor_identity = executor.file_identity().unwrap();
        let executor_contents = std::fs::read(&executor_path).unwrap();
        if hard_link {
            std::fs::hard_link(&executor_path, &path).unwrap();
        } else {
            symlink(&executor_path, &path).unwrap();
        }
        assert!(owner_is_alive(&database, &lease.id).is_err());
        reconcile_jobs(&conn, &database).unwrap();
        assert_eq!(state(&conn), "updating");
        finish_job(&conn, "fixture", "job", "update", true, "").unwrap();
        drop(lease);
        reconcile_jobs(&conn, &database).unwrap();
        assert!(std::fs::symlink_metadata(&path).is_ok());
        assert!(evidence.exists());
        assert_eq!(std::fs::read(&executor_path).unwrap(), executor_contents);
        let metadata = std::fs::metadata(&executor_path).unwrap();
        assert_eq!((metadata.dev(), metadata.ino()), executor_identity);
        assert!(ReleaseLockGuard::acquire(&executor_path, Duration::ZERO).is_err());
        assert_eq!(state(&conn), "completed");
        drop((conn, executor));
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
#[cfg(unix)]
fn owner_directory_symlink_substitution_is_not_followed_during_cleanup() {
    use std::os::unix::fs::symlink;

    let (root, _, database, conn) = fixture();
    let lease = OwnerLease::create(&database).unwrap();
    insert(&conn, &lease.id);
    finish_job(&conn, "fixture", "job", "update", true, "").unwrap();
    let directory = database.with_extension("lifecycle-owners");
    let saved = root.join("saved-owners");
    let substituted = root.join("unrelated-owners");
    std::fs::create_dir(&substituted).unwrap();
    let sentinel = substituted.join(&lease.id);
    std::fs::write(&sentinel, b"unrelated executor evidence").unwrap();
    std::fs::rename(&directory, &saved).unwrap();
    symlink(&substituted, &directory).unwrap();
    drop(lease);
    reconcile_jobs(&conn, &database).unwrap();
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        b"unrelated executor evidence"
    );
    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 1);
    std::fs::remove_file(&directory).unwrap();
    std::fs::rename(&saved, &directory).unwrap();
    reconcile_jobs(&conn, &database).unwrap();
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
    assert!(sentinel.exists());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_owner_survives_same_process_reopen_and_dead_owner_is_interrupted() {
    let (root, cfg, database, conn) = fixture();
    let lease = OwnerLease::create(&database).unwrap();
    let path = lease_path(&database, &lease.id).unwrap();
    insert(&conn, &lease.id);
    let replacement_instance = OwnerLease::create(&database).unwrap();
    assert_ne!(replacement_instance.id, lease.id);
    drop(replacement_instance);
    assert!(admission(&cfg).is_err());
    assert_eq!(state(&conn), "updating");
    check_reservation(
        &conn,
        ReservationTarget::Service("fixture.timer"),
        "job",
        None,
    )
    .unwrap();
    assert!(check_reservation(
        &conn,
        ReservationTarget::Package("fixture"),
        "job",
        Some("remove")
    )
    .is_err());
    check_reservation(
        &conn,
        ReservationTarget::Package("other"),
        "",
        Some("remove"),
    )
    .unwrap();
    drop(lease);
    assert!(path.exists());
    admission(&cfg).unwrap();
    assert_eq!(state(&conn), "interrupted");
    assert!(!path.exists());
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(unix)]
fn inherited_maintenance_survives_guard_drop_until_child_exits() {
    let (root, cfg, _database, conn) = fixture();
    let path = crate::ensure_interoperable_maintenance_lock_file(&cfg).unwrap();
    let guard = ReleaseLockGuard::acquire(&path, Duration::ZERO).unwrap();
    let mut command = Command::new("/bin/cat");
    command.stdin(Stdio::piped()).stdout(Stdio::null());
    guard.preserve_in_child(&mut command).unwrap();
    let mut child = command.spawn().unwrap();
    drop(command);
    drop(guard);
    assert!(admission(&cfg).is_err());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    admission(&cfg).unwrap();
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn corrupt_lifecycle_table_preserves_explicit_rollback_admission() {
    use std::io::{Seek, SeekFrom};
    let (root, cfg, database, conn) = fixture();
    let lease = OwnerLease::create(&database).unwrap();
    insert(&conn, &lease.id);
    let page: u64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name='package_lifecycle_jobs'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let size: u64 = conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    drop(conn);
    let mut file = OpenOptions::new().write(true).open(&database).unwrap();
    file.seek(SeekFrom::Start((page - 1) * size)).unwrap();
    file.write_all(&[0xff]).unwrap();
    file.sync_all().unwrap();
    drop(file);
    let lock = crate::ensure_interoperable_maintenance_lock_file(&cfg).unwrap();
    let _guard = ReleaseLockGuard::acquire(lock, Duration::ZERO).unwrap();
    assert!(
        crate::admin::ensure_no_active_package_lifecycle_jobs(&cfg, ReleaseCommand::Deploy)
            .is_err()
    );
    crate::admin::ensure_no_active_package_lifecycle_jobs(&cfg, ReleaseCommand::Rollback).unwrap();
    drop(lease);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unknown_owners_fail_closed_and_runner_lock_prevents_premature_reconciliation() {
    let (root, cfg, database, conn) = fixture();
    let lease = OwnerLease::create(&database).unwrap();
    insert(&conn, &lease.id);
    let lock = crate::ensure_interoperable_maintenance_lock_file(&cfg).unwrap();
    let runner = ReleaseLockGuard::acquire(&lock, Duration::ZERO).unwrap();
    drop(lease);
    assert!(admission(&cfg).is_err());
    assert_eq!(state(&conn), "updating");
    drop(runner);
    admission(&cfg).unwrap();
    assert_eq!(state(&conn), "interrupted");
    for unknown in ["", "bad-identity", "c37209aa-a27b-4812-b2ae-cbb605d04135"] {
        conn.execute(
            "UPDATE package_lifecycle_jobs SET status='updating',owner_id=?1",
            [unknown],
        )
        .unwrap();
        assert!(admission(&cfg).is_err());
        assert_eq!(state(&conn), "updating");
    }
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn standalone_recovers_crashed_api_without_starting_api_or_erasing_release_recovery() {
    const WORKER: &str = "AF_OWNER_CRASH_FIXTURE";
    if let Some(database) = std::env::var_os(WORKER) {
        let database = PathBuf::from(database);
        let conn = Connection::open(&database).unwrap();
        let lease = OwnerLease::create(&database).unwrap();
        insert(&conn, &lease.id);
        println!("OWNER_READY");
        std::io::stdout().flush().unwrap();
        let mut release = [0u8];
        std::io::stdin().read_exact(&mut release).unwrap();
        drop(lease);
        return;
    }
    let (root, cfg, database, conn) = fixture();
    std::fs::create_dir_all(&cfg.releases_dir).unwrap();
    let recovery = cfg.releases_dir.join(".recovery_state.json");
    std::fs::write(&recovery, b"release-recovery-sentinel").unwrap();
    let test_name = format!(
        "{}::standalone_recovers_crashed_api_without_starting_api_or_erasing_release_recovery",
        module_path!()
            .strip_prefix("af_release::")
            .unwrap_or(module_path!())
    );
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test_name, "--nocapture"])
        .env(WORKER, &database)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        if line.contains("OWNER_READY") {
            break;
        }
    }
    assert!(admission(&cfg).is_err());
    let owner: String = conn
        .query_row("SELECT owner_id FROM package_lifecycle_jobs", [], |row| {
            row.get(0)
        })
        .unwrap();
    let path = lease_path(&database, &owner).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(path.exists());
    assert!(!owner_is_alive(&database, &owner).unwrap());
    admission(&cfg).unwrap();
    assert_eq!(state(&conn), "interrupted");
    assert!(!path.exists());
    assert_eq!(
        std::fs::read(&recovery).unwrap(),
        b"release-recovery-sentinel"
    );
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn retention_state_persists_survives_failed_purge_and_clears_on_purge_or_reinstall() {
    let root =
        std::env::temp_dir().join(format!("af-lifecycle-retention-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = root.join("aetherflow.db");
    let mut conn = Connection::open(&db).unwrap();
    initialize_schema(&conn).unwrap();

    // 1. Retained remove records retention_state='retained'
    let lease1 = admit_job(
        &mut conn,
        "rclone",
        "job-remove-retained",
        "remove",
        "2026-11-22T00:00:01Z",
        &[],
    )
    .unwrap();
    finish_job_with_diagnostics(
        &conn,
        "rclone",
        "job-remove-retained",
        "remove",
        true,
        LifecycleJobDiagnostics {
            retention_state: Some(RETENTION_STATE_RETAINED),
            ..Default::default()
        },
    )
    .unwrap();
    drop(lease1);

    let rec = query_package_retention_history(&conn, "rclone")
        .unwrap()
        .expect("retained removal record");
    assert_eq!(rec.action, "remove");
    assert_eq!(rec.retention_state, RETENTION_STATE_RETAINED);
    assert!(query_retained_lifecycle_packages(&conn)
        .unwrap()
        .contains("rclone"));

    // 2. A subsequent failed purge overwrites package_lifecycle_jobs with status='failed',
    //    but history query still recovers the prior completed retained removal.
    let lease2 = admit_job(
        &mut conn,
        "rclone",
        "job-purge-failed",
        "remove",
        "2026-11-22T00:01:00Z",
        &[],
    )
    .unwrap();
    finish_job_with_diagnostics(
        &conn,
        "rclone",
        "job-purge-failed",
        "remove",
        false,
        LifecycleJobDiagnostics {
            failure_category: "runtime",
            retention_state: Some(RETENTION_STATE_PURGED),
            ..Default::default()
        },
    )
    .unwrap();
    drop(lease2);

    let after_failed = query_package_retention_history(&conn, "rclone")
        .unwrap()
        .expect("prior completed retained removal preserved in history");
    assert_eq!(after_failed.job_id, "job-remove-retained");
    assert_eq!(after_failed.retention_state, RETENTION_STATE_RETAINED);
    assert!(query_retained_lifecycle_packages(&conn)
        .unwrap()
        .contains("rclone"));

    // 3. A successful purge records retention_state='purged'.
    let lease3 = admit_job(
        &mut conn,
        "rclone",
        "job-purge-ok",
        "remove",
        "2026-11-22T00:02:00Z",
        &[],
    )
    .unwrap();
    finish_job_with_diagnostics(
        &conn,
        "rclone",
        "job-purge-ok",
        "remove",
        true,
        LifecycleJobDiagnostics {
            retention_state: Some(RETENTION_STATE_PURGED),
            ..Default::default()
        },
    )
    .unwrap();
    drop(lease3);

    let after_purge = query_package_retention_history(&conn, "rclone")
        .unwrap()
        .expect("completed purge record");
    assert_eq!(after_purge.job_id, "job-purge-ok");
    assert_eq!(after_purge.retention_state, RETENTION_STATE_PURGED);
    assert!(!query_retained_lifecycle_packages(&conn)
        .unwrap()
        .contains("rclone"));

    // 4. Older schema without retention_state column is tolerated gracefully.
    let legacy_conn = Connection::open_in_memory().unwrap();
    legacy_conn
        .execute_batch(
            "CREATE TABLE package_lifecycle_jobs (
                package_id TEXT PRIMARY KEY,
                job_id TEXT NOT NULL,
                action TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL
            );
            INSERT INTO package_lifecycle_jobs VALUES ('rclone','old-rm','remove','completed','2026-01-01T00:00:00Z');",
        )
        .unwrap();
    let legacy_rec = query_package_retention_history(&legacy_conn, "rclone")
        .unwrap()
        .expect("legacy remove record");
    assert_eq!(legacy_rec.action, "remove");
    assert_eq!(legacy_rec.retention_state, "");
    assert!(query_retained_lifecycle_packages(&legacy_conn)
        .unwrap()
        .is_empty());

    drop(conn);
    let _ = std::fs::remove_dir_all(root);
}
