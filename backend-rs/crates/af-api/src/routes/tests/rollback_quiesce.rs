use super::*;

#[tokio::test]
async fn test_candidate_receipt_restoration_quiesces_stopped_units_before_restoring_and_restarts_afterward(
) {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-quiesce-order-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let orig_root = std::env::var("AETHERFLOW_FS_ROOT").ok();
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let receipt_file = temp_dir.join("opt/syncthing/.af-version");
    let _ = std::fs::create_dir_all(receipt_file.parent().unwrap());
    std::fs::write(&receipt_file, b"v1.0.0").unwrap();

    // 1. Create snapshot
    let snapshots = vec![(
        receipt_file.clone(),
        Some(ReceiptSnapshotEntry::from(b"v1.0.0".to_vec())),
    )];

    // 2. Simulate installer having overwritten the receipt to v2.0.0
    std::fs::write(&receipt_file, b"v2.0.0").unwrap();

    let stopped_units = vec!["syncthing.service".to_string()];
    let timeline = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let receipt_at_stop = std::sync::Arc::new(std::sync::Mutex::new(None));
    let receipt_at_start = std::sync::Arc::new(std::sync::Mutex::new(None));

    let t_clone = timeline.clone();
    let r_stop_clone = receipt_at_stop.clone();
    let r_start_clone = receipt_at_start.clone();
    let receipt_file_clone = receipt_file.clone();

    let (restore_err, restart_fails) = quiesce_and_restore_candidate_receipts_with(
        "syncthing",
        &stopped_units,
        &stopped_units,
        &snapshots,
        false,
        move |unit, action| {
            let t_clone = t_clone.clone();
            let r_stop_clone = r_stop_clone.clone();
            let r_start_clone = r_start_clone.clone();
            let r_file = receipt_file_clone.clone();
            async move {
                let cur_content = std::fs::read_to_string(&r_file).unwrap_or_default();
                t_clone.lock().unwrap().push(format!("{action} {unit}"));
                if action == "stop" {
                    *r_stop_clone.lock().unwrap() = Some(cur_content);
                } else if action == "start" {
                    *r_start_clone.lock().unwrap() = Some(cur_content);
                }
                Ok(())
            }
        },
        |_unit| "running".to_string(),
    )
    .await;

    assert!(restore_err.is_none(), "Receipt restoration should succeed");
    assert!(restart_fails.is_empty(), "Service restart should succeed");

    let events = timeline.lock().unwrap().clone();
    assert_eq!(
        events,
        vec!["stop syncthing.service", "start syncthing.service"],
        "Must stop (quiesce) unit BEFORE restoration, and start unit AFTER restoration"
    );

    // Crucial verification: at time of "stop", the receipt was un-restored (v2.0.0)
    assert_eq!(
        receipt_at_stop.lock().unwrap().as_deref(),
        Some("v2.0.0"),
        "Unit must be stopped BEFORE receipt is restored"
    );

    // At time of "start", the receipt was restored (v1.0.0)
    assert_eq!(
        receipt_at_start.lock().unwrap().as_deref(),
        Some("v1.0.0"),
        "Unit must be started AFTER receipt is restored"
    );

    // Final disk state
    assert_eq!(std::fs::read(&receipt_file).unwrap(), b"v1.0.0");

    if let Some(r) = orig_root {
        std::env::set_var("AETHERFLOW_FS_ROOT", r);
    } else {
        std::env::remove_var("AETHERFLOW_FS_ROOT");
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_candidate_receipt_quiesce_failure_skips_restoration_and_restart() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-quiesce-fail-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let orig_root = std::env::var("AETHERFLOW_FS_ROOT").ok();
    std::env::set_var("AETHERFLOW_FS_ROOT", &temp_dir);

    let receipt_file = temp_dir.join("opt/syncthing/.af-version");
    let _ = std::fs::create_dir_all(receipt_file.parent().unwrap());
    std::fs::write(&receipt_file, b"v2.0.0").unwrap();

    let snapshots = vec![(
        receipt_file.clone(),
        Some(ReceiptSnapshotEntry::from(b"v1.0.0".to_vec())),
    )];

    let stopped_units = vec!["syncthing.service".to_string()];
    let timeline = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let t_clone = timeline.clone();

    let (restore_err, restart_fails) = quiesce_and_restore_candidate_receipts_with(
        "syncthing",
        &stopped_units,
        &stopped_units,
        &snapshots,
        false,
        move |unit, action| {
            let t_clone = t_clone.clone();
            async move {
                t_clone.lock().unwrap().push(format!("{action} {unit}"));
                if action == "stop" {
                    anyhow::bail!("systemctl stop failed: device or resource busy");
                }
                Ok(())
            }
        },
        |_unit| "running".to_string(),
    )
    .await;

    assert!(
        restore_err.is_some(),
        "Must return error when quiescence fails"
    );
    let err_msg = restore_err.unwrap();
    assert!(
        err_msg.contains("Skipped candidate receipt restoration because service quiescence failed")
    );
    assert_eq!(restart_fails.len(), 1);
    assert!(restart_fails[0].contains("Failed to quiesce unit 'syncthing.service'"));

    let events = timeline.lock().unwrap().clone();
    assert_eq!(
        events,
        vec!["stop syncthing.service"],
        "Must not attempt to start after quiesce failure"
    );

    // Crucial: restore_candidate_receipts must NOT have been called, receipt remains v2.0.0
    assert_eq!(
        std::fs::read(&receipt_file).unwrap(),
        b"v2.0.0",
        "Receipt must NOT be modified when quiescence fails"
    );

    if let Some(r) = orig_root {
        std::env::set_var("AETHERFLOW_FS_ROOT", r);
    } else {
        std::env::remove_var("AETHERFLOW_FS_ROOT");
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}
