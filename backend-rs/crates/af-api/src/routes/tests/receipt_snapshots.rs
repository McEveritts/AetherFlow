use super::*;

#[test]
fn test_candidate_receipt_snapshot_and_restoration_with_target_certification_failure() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let temp_dir = std::env::temp_dir().join(format!("af-test-receipt-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let orig_root = std::env::var("AETHERFLOW_FS_ROOT").ok();
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let syncthing_ver = temp_dir.join("var/lib/syncthing/.af-version");
    let _ = std::fs::create_dir_all(syncthing_ver.parent().unwrap());
    std::fs::write(&syncthing_ver, b"v1.0.0").unwrap();

    let opt_syncthing = temp_dir.join("opt/syncthing/.af-version");

    // 1. Snapshot candidate receipts
    let snapshots = snapshot_candidate_receipts("syncthing").unwrap();
    assert!(snapshots
        .iter()
        .any(|(p, bytes)| p == &syncthing_ver && bytes.as_deref() == Some(b"v1.0.0")));
    assert!(snapshots
        .iter()
        .any(|(p, bytes)| p == &opt_syncthing && bytes.is_none()));

    // 2. Simulate installer making changes (overwriting existing, creating new)
    std::fs::write(&syncthing_ver, b"v2.0.0").unwrap();
    let _ = std::fs::create_dir_all(opt_syncthing.parent().unwrap());
    std::fs::write(&opt_syncthing, b"v2.0.0").unwrap();

    // 3. Target certification fails -> restore candidate receipts
    restore_candidate_receipts(&snapshots).unwrap();

    // 4. Verify previous receipt is restored and new receipt was removed
    assert_eq!(std::fs::read(&syncthing_ver).unwrap(), b"v1.0.0");
    assert!(
        !opt_syncthing.exists(),
        "uncertified new receipt must be removed"
    );

    // 5. Verify TargetVerification reports stage target_certification_after_install_commit
    let job_id = "test-target-cert-job";
    let _ = af_services::try_start_package_job(af_services::PackageJobInfo {
        job_id: job_id.into(),
        package_id: "syncthing".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 10,
        last_line: "init".into(),
        started_at: "test-time".into(),
        expected_target_version: Some("v3.0.0".into()),
    });
    finish_package_lifecycle(
            "syncthing",
            "update",
            Some(af_services::PackageJobFailure::TargetVerification),
            95,
            "Target certification failed after installer execution (runtime state may be partially committed): expected v3.0.0, achieved v2.0.0",
            "test-time",
            job_id,
            Some("v3.0.0"),
            Some("v2.0.0"),
            &[],
        );
    let outcome = af_services::get_package_job_outcome("syncthing").unwrap();
    assert_eq!(outcome.status, "failed");
    assert_eq!(
        outcome.failed_stage.as_deref(),
        Some("target_certification_after_install_commit")
    );
    assert!(outcome
        .sanitized_summary
        .as_ref()
        .unwrap()
        .contains("Target certification failed after installer execution"));
    assert_eq!(
        outcome.message,
        af_services::PackageJobFailure::TargetVerification.summary()
    );

    if let Some(r) = orig_root {
        std::env::set_var("AETHERFLOW_FS_ROOT", r);
    } else {
        std::env::remove_var("AETHERFLOW_FS_ROOT");
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_candidate_receipt_symlink_swap_restoration_does_not_overwrite_victim() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-symlink-swap-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let orig_root = std::env::var("AETHERFLOW_FS_ROOT").ok();
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let receipt_path = temp_dir.join("var/lib/radarr/.af-version");
    std::fs::create_dir_all(receipt_path.parent().unwrap()).unwrap();
    std::fs::write(&receipt_path, b"1.0.0").unwrap();

    let victim_file = temp_dir.join("victim");
    std::fs::write(&victim_file, b"VICTIM_INTACT_CONTENT").unwrap();

    // 1. Snapshot candidate receipts
    let snapshots = snapshot_candidate_receipts("radarr").unwrap();
    assert!(snapshots
        .iter()
        .any(|(p, bytes)| p == &receipt_path && bytes.as_deref() == Some(b"1.0.0")));

    // 2. Attacker swaps receipt for a symlink pointing to /tmp/victim
    std::fs::remove_file(&receipt_path).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim_file, &receipt_path).unwrap();

    // 3. Restore candidate receipts
    let restore_res = restore_candidate_receipts(&snapshots);
    assert!(
        restore_res.is_ok(),
        "Restoration should succeed: {:?}",
        restore_res
    );

    // 4. Victim file must NOT be overwritten!
    let victim_content = std::fs::read(&victim_file).unwrap();
    assert_eq!(victim_content, b"VICTIM_INTACT_CONTENT");

    // 5. Receipt file must be restored as a regular file (not a symlink) with original bytes
    let meta = std::fs::symlink_metadata(&receipt_path).unwrap();
    assert!(
        meta.file_type().is_file(),
        "Receipt must be restored as a regular file"
    );
    assert!(
        !meta.file_type().is_symlink(),
        "Receipt must not be a symlink"
    );
    assert_eq!(std::fs::read(&receipt_path).unwrap(), b"1.0.0");

    if let Some(r) = orig_root {
        std::env::set_var("AETHERFLOW_FS_ROOT", r);
    } else {
        std::env::remove_var("AETHERFLOW_FS_ROOT");
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_candidate_receipt_snapshot_fails_closed_on_symlink_fifo_or_oversized() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-bad-receipt-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let orig_root = std::env::var("AETHERFLOW_FS_ROOT").ok();
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let receipt_path = temp_dir.join("var/lib/sonarr/.af-version");
    std::fs::create_dir_all(receipt_path.parent().unwrap()).unwrap();

    // 1. Symlink at receipt path fails closed
    let dummy_target = temp_dir.join("dummy_target");
    std::fs::write(&dummy_target, b"test").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dummy_target, &receipt_path).unwrap();
    let sym_err = snapshot_candidate_receipts("sonarr");
    assert!(
        sym_err.is_err(),
        "Snapshot must fail closed on symlink receipt"
    );
    assert!(sym_err.unwrap_err().contains("symlink or non-regular file"));
    let _ = std::fs::remove_file(&receipt_path);

    // 2. FIFO at receipt path fails closed
    #[cfg(unix)]
    {
        let cstr = std::ffi::CString::new(receipt_path.as_os_str().as_bytes()).unwrap();
        let res = unsafe { libc::mkfifo(cstr.as_ptr(), 0o644) };
        assert_eq!(res, 0);
        let fifo_err = snapshot_candidate_receipts("sonarr");
        assert!(
            fifo_err.is_err(),
            "Snapshot must fail closed on FIFO receipt"
        );
        assert!(fifo_err
            .unwrap_err()
            .contains("symlink or non-regular file"));
        let _ = std::fs::remove_file(&receipt_path);
    }

    // 3. File > 64 KiB at receipt path fails closed
    let oversized = vec![b'X'; 64 * 1024 + 1];
    std::fs::write(&receipt_path, &oversized).unwrap();
    let size_err = snapshot_candidate_receipts("sonarr");
    assert!(
        size_err.is_err(),
        "Snapshot must fail closed on oversized receipt"
    );
    assert!(size_err.unwrap_err().contains("exceeds 64 KiB limit"));
    let _ = std::fs::remove_file(&receipt_path);

    // 4. Ancestor directory being a symlink fails closed
    let ancestor_link = temp_dir.join("var/lib/sonarr");
    let _ = std::fs::remove_dir(&ancestor_link);
    let real_dir = temp_dir.join("real_sonarr");
    std::fs::create_dir_all(&real_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_dir, &ancestor_link).unwrap();
    std::fs::write(ancestor_link.join(".af-version"), b"1.0.0").unwrap();
    let ancestor_err = snapshot_candidate_receipts("sonarr");
    assert!(
        ancestor_err.is_err(),
        "Snapshot must fail closed on symlink ancestor"
    );
    assert!(ancestor_err.unwrap_err().contains("is a symlink"));

    if let Some(r) = orig_root {
        std::env::set_var("AETHERFLOW_FS_ROOT", r);
    } else {
        std::env::remove_var("AETHERFLOW_FS_ROOT");
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}
