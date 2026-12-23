use super::*;
use axum::http::StatusCode;

#[test]
fn channel_validation_rejects_unknown_channel_undeclared_nightly_and_remove_switch() {
    let _guard = TEST_EXECUTION_SERIALIZER.blocking_lock();
    let _catalog = crate::RepoCatalogEnvGuard::pin();

    // Stable & empty are allowed for any package.
    let stable_req = PackageRunnerRequest {
        action: "install".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: String::new(),
        channel_switch: false,
        ..Default::default()
    };
    let resolved = validate_and_resolve_package_channel(&stable_req).unwrap();
    assert_eq!(resolved.channel, "stable");
    assert!(!resolved.channel_switch);
    assert_eq!(resolved.version_scheme, None);

    // Declared nightly resolves with its version_scheme on update with confirmed target.
    let nightly_req = PackageRunnerRequest {
        action: "update".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        expected_target_version: Some("4.0.15-develop.1".into()),
        update_channel: "nightly".into(),
        channel_switch: true,
        ..Default::default()
    };
    let resolved_nightly = validate_and_resolve_package_channel(&nightly_req).unwrap();
    assert_eq!(resolved_nightly.channel, "nightly");
    assert!(resolved_nightly.channel_switch);
    assert_eq!(resolved_nightly.version_scheme.as_deref(), Some("semver"));

    // Leaving nightly (channel=stable, channel_switch=true) with confirmed target also exports nightly's scheme.
    let leave_nightly_req = PackageRunnerRequest {
        action: "update".into(),
        package_id: "jellyseerr".into(),
        script_name: "installpackage-jellyseerr".into(),
        expected_target_version: Some("2.5.0".into()),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    let resolved_leave = validate_and_resolve_package_channel(&leave_nightly_req).unwrap();
    assert_eq!(resolved_leave.channel, "stable");
    assert!(resolved_leave.channel_switch);
    assert_eq!(resolved_leave.version_scheme.as_deref(), Some("commit"));

    // channel_switch on `install` is always rejected (with or without target).
    let install_switch_no_target = PackageRunnerRequest {
        action: "install".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(
        validate_and_resolve_package_channel(&install_switch_no_target).is_err(),
        "install with channel_switch=true must be rejected"
    );
    let install_switch_with_target = PackageRunnerRequest {
        expected_target_version: Some("4.0.14".into()),
        ..install_switch_no_target.clone()
    };
    assert!(
        validate_and_resolve_package_channel(&install_switch_with_target).is_err(),
        "install with channel_switch=true must be rejected even with target"
    );

    // channel_switch on `update` without an explicit confirmed target is rejected.
    let update_switch_no_target = PackageRunnerRequest {
        action: "update".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        expected_target_version: None,
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(
        validate_and_resolve_package_channel(&update_switch_no_target).is_err(),
        "update with channel_switch=true and no target must be rejected"
    );
    let update_switch_blank_target = PackageRunnerRequest {
        expected_target_version: Some("   ".into()),
        ..update_switch_no_target.clone()
    };
    assert!(
        validate_and_resolve_package_channel(&update_switch_blank_target).is_err(),
        "update with channel_switch=true and blank target must be rejected"
    );

    // channel_switch on `reinstall` is rejected for nightly or while nightly is still declared.
    let reinstall_switch_nightly = PackageRunnerRequest {
        action: "reinstall".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "nightly".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(
        validate_and_resolve_package_channel(&reinstall_switch_nightly).is_err(),
        "reinstall to nightly with channel_switch=true must be rejected"
    );
    let reinstall_switch_declared = PackageRunnerRequest {
        action: "reinstall".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(
        validate_and_resolve_package_channel(&reinstall_switch_declared).is_err(),
        "reinstall with channel_switch=true must be rejected while nightly is still declared"
    );

    // Normal reinstall (channel_switch=false) keeps either stable or nightly.
    let normal_reinstall_nightly = PackageRunnerRequest {
        action: "reinstall".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "nightly".into(),
        channel_switch: false,
        ..Default::default()
    };
    let resolved_normal_re =
        validate_and_resolve_package_channel(&normal_reinstall_nightly).unwrap();
    assert_eq!(resolved_normal_re.channel, "nightly");
    assert!(!resolved_normal_re.channel_switch);
    assert_eq!(resolved_normal_re.version_scheme.as_deref(), Some("semver"));

    // Unknown channel rejected.
    let bad_channel = PackageRunnerRequest {
        action: "install".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "beta".into(),
        ..Default::default()
    };
    assert!(validate_and_resolve_package_channel(&bad_channel).is_err());

    // Undeclared nightly rejected against runner's own catalog (e.g. syncthing has no nightly).
    let undeclared_nightly = PackageRunnerRequest {
        action: "install".into(),
        package_id: "syncthing".into(),
        script_name: "installpackage-syncthing".into(),
        update_channel: "nightly".into(),
        ..Default::default()
    };
    let err = validate_and_resolve_package_channel(&undeclared_nightly).unwrap_err();
    assert!(err.contains("nightly"), "unexpected error: {err}");

    // Unknown package refused for nightly.
    let unknown_pkg_nightly = PackageRunnerRequest {
        action: "install".into(),
        package_id: "nonexistentpkg".into(),
        script_name: "installpackage-nonexistentpkg".into(),
        update_channel: "nightly".into(),
        ..Default::default()
    };
    assert!(validate_and_resolve_package_channel(&unknown_pkg_nightly).is_err());

    // channel_switch on remove is rejected.
    let remove_switch = PackageRunnerRequest {
        action: "remove".into(),
        package_id: "sonarr".into(),
        script_name: "removepackage-sonarr".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(validate_and_resolve_package_channel(&remove_switch).is_err());

    // Stable channel_switch on a stable-only package (syncthing) is rejected unless DB says installed_channel=nightly.
    // Catalog-withdrawal escape works via `reinstall` (no target required) OR `update` (with confirmed target).
    let stable_only_pkg = crate::get_runner_package_definition("syncthing").unwrap();
    let stable_only_switch = PackageRunnerRequest {
        action: "reinstall".into(),
        package_id: "syncthing".into(),
        script_name: "installpackage-syncthing".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    let stable_only_update_switch = PackageRunnerRequest {
        action: "update".into(),
        package_id: "syncthing".into(),
        script_name: "installpackage-syncthing".into(),
        expected_target_version: Some("1.28.0".into()),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    assert!(
        validate_and_resolve_package_channel_with_pkg(
            &stable_only_switch,
            Some(&stable_only_pkg),
            None
        )
        .is_err(),
        "stable-only package with no installed nightly must reject channel_switch=true"
    );
    assert!(
        validate_and_resolve_package_channel_with_pkg(
            &stable_only_switch,
            Some(&stable_only_pkg),
            Some("stable")
        )
        .is_err(),
        "stable-only package installed on stable must reject channel_switch=true"
    );
    let empty_channel_switch = PackageRunnerRequest {
        update_channel: String::new(),
        ..stable_only_switch.clone()
    };
    assert!(
        validate_and_resolve_package_channel_with_pkg(
            &empty_channel_switch,
            Some(&stable_only_pkg),
            None
        )
        .is_err(),
        "empty channel (stable) with channel_switch=true on stable-only package must be rejected"
    );
    let removed_nightly_escape = validate_and_resolve_package_channel_with_pkg(
        &stable_only_switch,
        Some(&stable_only_pkg),
        Some("nightly"),
    )
    .expect("leaving a removed nightly channel via reinstall must be allowed when DB says installed=nightly");
    assert_eq!(removed_nightly_escape.channel, "stable");
    assert!(removed_nightly_escape.channel_switch);
    assert_eq!(removed_nightly_escape.version_scheme, None);

    let removed_nightly_update_escape = validate_and_resolve_package_channel_with_pkg(
        &stable_only_update_switch,
        Some(&stable_only_pkg),
        Some("nightly"),
    )
    .expect("leaving a removed nightly channel via targeted update must be allowed when DB says installed=nightly");
    assert_eq!(removed_nightly_update_escape.channel, "stable");
    assert!(removed_nightly_update_escape.channel_switch);
    assert_eq!(removed_nightly_update_escape.version_scheme, None);

    // Wrapper rejects stable-only channel_switch when DB does not say installed=nightly,
    // and accepts it when the runner DB records installed_channel=nightly.
    let tmp_root = std::env::temp_dir().join(format!(
        "af-runner-ch-switch-guard-{}",
        uuid::Uuid::new_v4()
    ));
    let db_dir = tmp_root.join("var/lib/aetherflow");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("aetherflow.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        af_db::ensure_package_update_channels_schema(&conn).unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "syncthing", "stable", "admin")
            .unwrap();
    }
    assert!(
        validate_and_resolve_package_channel_in_root(&stable_only_switch, Some(&tmp_root)).is_err(),
        "wrapper must reject stable channel_switch when DB says installed=stable"
    );
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        af_db::record_installed_package_channel_with_conn(&conn, "syncthing", "nightly", "admin")
            .unwrap();
    }
    let wrapper_allowed =
        validate_and_resolve_package_channel_in_root(&stable_only_switch, Some(&tmp_root))
            .expect("wrapper must allow leaving removed nightly when DB says installed=nightly");
    assert_eq!(wrapper_allowed.channel, "stable");
    assert!(wrapper_allowed.channel_switch);
    assert_eq!(wrapper_allowed.version_scheme, None);
    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[tokio::test]
async fn handle_package_refuses_undeclared_nightly_and_invalid_channel_requests() {
    let _guard = TEST_EXECUTION_SERIALIZER.lock().await;
    let _catalog = crate::RepoCatalogEnvGuard::pin();

    let undeclared = crate::handle_package(
        None,
        axum::Json(PackageRunnerRequest {
            action: "install".into(),
            package_id: "syncthing".into(),
            script_name: "installpackage-syncthing".into(),
            update_channel: "nightly".into(),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(undeclared.status(), StatusCode::BAD_REQUEST);

    let unknown_ch = crate::handle_package(
        None,
        axum::Json(PackageRunnerRequest {
            action: "install".into(),
            package_id: "sonarr".into(),
            script_name: "installpackage-sonarr".into(),
            update_channel: "canary".into(),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(unknown_ch.status(), StatusCode::BAD_REQUEST);

    let remove_switch = crate::handle_package(
        None,
        axum::Json(PackageRunnerRequest {
            action: "remove".into(),
            package_id: "sonarr".into(),
            script_name: "removepackage-sonarr".into(),
            update_channel: "stable".into(),
            channel_switch: true,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(remove_switch.status(), StatusCode::BAD_REQUEST);

    // Stable-only package with channel_switch=true must be rejected by handle_package.
    let tmp_root = std::env::temp_dir().join(format!(
        "af-runner-handle-pkg-switch-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&tmp_root).unwrap();
    let _fs_env = EnvVarGuard::new(&[("AETHERFLOW_FS_ROOT", Some(tmp_root.to_str().unwrap()))]);
    let stable_only_switch = crate::handle_package(
        None,
        axum::Json(PackageRunnerRequest {
            action: "update".into(),
            package_id: "syncthing".into(),
            script_name: "updatepackage-syncthing".into(),
            update_channel: "stable".into(),
            channel_switch: true,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(stable_only_switch.status(), StatusCode::BAD_REQUEST);

    // Hand-crafted runner requests: install+switch, untargeted update+switch, and
    // non-withdrawal reinstall+switch must all be rejected by handle_package with 400.
    let handcrafted_requests = [
        PackageRunnerRequest {
            action: "install".into(),
            package_id: "sonarr".into(),
            script_name: "installpackage-sonarr".into(),
            update_channel: "stable".into(),
            channel_switch: true,
            ..Default::default()
        },
        PackageRunnerRequest {
            action: "update".into(),
            package_id: "sonarr".into(),
            script_name: "installpackage-sonarr".into(),
            expected_target_version: None,
            update_channel: "stable".into(),
            channel_switch: true,
            ..Default::default()
        },
        PackageRunnerRequest {
            action: "reinstall".into(),
            package_id: "sonarr".into(),
            script_name: "installpackage-sonarr".into(),
            update_channel: "stable".into(),
            channel_switch: true,
            ..Default::default()
        },
        PackageRunnerRequest {
            action: "reinstall".into(),
            package_id: "sonarr".into(),
            script_name: "installpackage-sonarr".into(),
            update_channel: "nightly".into(),
            channel_switch: true,
            ..Default::default()
        },
    ];
    for bad_req in handcrafted_requests {
        let resp = crate::handle_package(None, axum::Json(bad_req.clone())).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "hand-crafted request must be rejected: {bad_req:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_root);
}
