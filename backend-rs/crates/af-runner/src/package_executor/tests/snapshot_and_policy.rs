use super::*;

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
