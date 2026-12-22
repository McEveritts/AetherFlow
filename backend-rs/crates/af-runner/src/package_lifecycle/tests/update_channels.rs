use super::*;
use crate::package_lifecycle::admitted_snapshots::{
    package_definition, with_scoped_package_channel,
};

fn nightly_package(mut pkg: Package) -> Package {
    pkg.update_channels.insert(
        af_models::UPDATE_CHANNEL_NIGHTLY.to_string(),
        af_models::PackageChannelSpec {
            label: "Nightly".to_string(),
            update_source: "github".to_string(),
            version_scheme: "semver".to_string(),
            comparable_with_stable: true,
            ..Default::default()
        },
    );
    pkg
}

#[tokio::test]
async fn coordinated_operation_records_preserves_and_clears_installed_channel() {
    // 1. Successful nightly install records installed_channel=nightly.
    let (root, path, conn, base_pkg) = fixture();
    af_db::ensure_package_update_channels_schema(&conn).unwrap();
    af_db::set_selected_package_channel_with_conn(&conn, "syncthing", "nightly", "admin").unwrap();

    let pkg = nightly_package(base_pkg);
    let mut install_req = request("install");
    install_req.update_channel = "nightly".to_string();
    let mut op =
        CoordinatedOperation::admit(conn, install_req, pkg.clone(), vec!["syncthing".into()])
            .unwrap();
    let backend = FakeBackend {
        root: Some(root.clone()),
        ..Default::default()
    };
    let (tx, _rx) = mpsc::channel(64);
    let receipt = op.execute(&backend, &tx).await.unwrap();
    assert_eq!(receipt.status, "completed");

    let check_conn = Connection::open(&path).unwrap();
    let row = af_db::get_package_update_channel_with_conn(&check_conn, "syncthing")
        .unwrap()
        .unwrap();
    assert_eq!(row.selected_channel, "nightly");
    assert_eq!(row.installed_channel.as_deref(), Some("nightly"));
    assert_eq!(row.stable_floor, None);

    // 2. Failed switch back to stable leaves installed_channel=nightly and stable_floor unchanged!
    af_db::set_selected_package_channel_with_conn(&check_conn, "syncthing", "stable", "admin")
        .unwrap();
    af_db::set_package_stable_floor_with_conn(&check_conn, "syncthing", Some("1.20.0")).unwrap();
    assert_eq!(
        af_db::get_package_update_channel_with_conn(&check_conn, "syncthing")
            .unwrap()
            .unwrap()
            .stable_floor
            .as_deref(),
        Some("1.20.0")
    );
    let mut fail_req = request("update");
    fail_req.update_channel = "stable".to_string();
    fail_req.expected_target_version = Some("1.21.0".to_string());
    fail_req.channel_switch = true;
    let mut fail_op =
        CoordinatedOperation::admit(check_conn, fail_req, pkg.clone(), vec!["syncthing".into()])
            .unwrap();
    let fail_backend = FakeBackend {
        root: Some(root.clone()),
        fail_script: true,
        ..Default::default()
    };
    let (tx2, _rx2) = mpsc::channel(64);
    let fail_receipt = fail_op.execute(&fail_backend, &tx2).await.unwrap();
    assert_eq!(fail_receipt.status, "failed");

    let check_conn2 = Connection::open(&path).unwrap();
    let after_fail = af_db::get_package_update_channel_with_conn(&check_conn2, "syncthing")
        .unwrap()
        .unwrap();
    assert_eq!(after_fail.selected_channel, "stable");
    assert_eq!(
        after_fail.installed_channel.as_deref(),
        Some("nightly"),
        "failed job must not alter installed_channel"
    );
    assert_eq!(
        after_fail.stable_floor.as_deref(),
        Some("1.20.0"),
        "failed job must not clear stable_floor"
    );

    // 3. Successful remove clears installed_channel to NULL while keeping selected_channel.
    af_db::set_selected_package_channel_with_conn(&check_conn2, "syncthing", "nightly", "admin")
        .unwrap();
    let rm_req = request("remove");
    let mut rm_op =
        CoordinatedOperation::admit(check_conn2, rm_req, pkg, vec!["syncthing".into()]).unwrap();
    let rm_backend = FakeBackend {
        root: Some(root.clone()),
        ..Default::default()
    };
    let (tx3, _rx3) = mpsc::channel(64);
    let rm_receipt = rm_op.execute(&rm_backend, &tx3).await.unwrap();
    assert_eq!(rm_receipt.status, "completed");

    let check_conn3 = Connection::open(&path).unwrap();
    let after_rm = af_db::get_package_update_channel_with_conn(&check_conn3, "syncthing")
        .unwrap()
        .unwrap();
    assert_eq!(after_rm.selected_channel, "nightly");
    assert_eq!(after_rm.installed_channel, None);
    assert_eq!(after_rm.stable_floor, None);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn coordinated_operation_admit_rejects_undeclared_nightly_and_scoped_channel_overlays_definition() {
    let (root, _path, conn, base_pkg) = fixture();
    let mut bad_req = request("install");
    bad_req.update_channel = "nightly".to_string();
    let err =
        CoordinatedOperation::admit(conn, bad_req, base_pkg.clone(), vec!["syncthing".into()])
            .err()
            .expect("undeclared nightly must be rejected at admission");
    assert!(err.to_string().contains("nightly"), "err={err}");

    let conn_sw = Connection::open(&_path).unwrap();
    let mut bad_install_switch = request("install");
    bad_install_switch.update_channel = "stable".to_string();
    bad_install_switch.channel_switch = true;
    let err_sw = CoordinatedOperation::admit(
        conn_sw,
        bad_install_switch,
        nightly_package(base_pkg.clone()),
        vec!["syncthing".into()],
    )
    .err()
    .expect("install with channel_switch=true must be rejected at admission");
    assert!(
        err_sw.to_string().contains("channel_switch"),
        "err={err_sw}"
    );

    // Through the coordinator SQLite lookup path, even when installed_channel=nightly,
    // reinstall+stable+channel_switch=true must be rejected by the "still declared" rule.
    let conn_re = Connection::open(&_path).unwrap();
    af_db::ensure_package_update_channels_schema(&conn_re).unwrap();
    af_db::record_installed_package_channel_with_conn(&conn_re, "syncthing", "nightly", "admin")
        .unwrap();
    let mut bad_reinstall_switch = request("reinstall");
    bad_reinstall_switch.update_channel = "stable".to_string();
    bad_reinstall_switch.channel_switch = true;
    let err_re = CoordinatedOperation::admit(
        conn_re,
        bad_reinstall_switch,
        nightly_package(base_pkg),
        vec!["syncthing".into()],
    )
    .err()
    .expect("reinstall switch while nightly is declared must be rejected at admission");
    assert!(
        err_re.to_string().contains("still declared"),
        "err={err_re}"
    );
    let _ = std::fs::remove_dir_all(&root);

    // Verify scoped package channel applies overlay inside scope and restores after exit.
    let _guard = crate::ENV_TEST_MUTEX.blocking_lock();
    let _catalog = crate::RepoCatalogEnvGuard::pin();

    let outside_before = package_definition("jellyseerr").unwrap();
    assert_eq!(outside_before.update_source, "github");
    assert!(outside_before.active_channel_spec.is_none());

    let inside = with_scoped_package_channel("jellyseerr", "nightly", || {
        package_definition("jellyseerr").unwrap()
    });
    assert_eq!(inside.update_source, "git");
    assert_eq!(inside.selected_channel, "nightly");
    assert!(inside.active_channel_spec.is_some());

    let outside_after = package_definition("jellyseerr").unwrap();
    assert_eq!(outside_after.update_source, "github");
    assert!(outside_after.active_channel_spec.is_none());
}
