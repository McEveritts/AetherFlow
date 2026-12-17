use super::*;
use axum::http::StatusCode;

#[test]
fn channel_validation_rejects_unknown_channel_undeclared_nightly_and_remove_switch() {
    let _guard = TEST_EXECUTION_SERIALIZER.blocking_lock();
    let _env = EnvVarGuard::new(&[
        ("AETHERFLOW_PACKAGES_CONFIG", None),
        ("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", None),
    ]);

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

    // Declared nightly resolves with its version_scheme.
    let nightly_req = PackageRunnerRequest {
        action: "update".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "nightly".into(),
        channel_switch: true,
        ..Default::default()
    };
    let resolved_nightly = validate_and_resolve_package_channel(&nightly_req).unwrap();
    assert_eq!(resolved_nightly.channel, "nightly");
    assert!(resolved_nightly.channel_switch);
    assert_eq!(resolved_nightly.version_scheme.as_deref(), Some("semver"));

    // Leaving nightly (channel=stable, channel_switch=true) also exports nightly's scheme.
    let leave_nightly_req = PackageRunnerRequest {
        action: "update".into(),
        package_id: "jellyseerr".into(),
        script_name: "installpackage-jellyseerr".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    };
    let resolved_leave = validate_and_resolve_package_channel(&leave_nightly_req).unwrap();
    assert_eq!(resolved_leave.channel, "stable");
    assert!(resolved_leave.channel_switch);
    assert_eq!(resolved_leave.version_scheme.as_deref(), Some("commit"));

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
}

#[test]
fn legacy_package_env_exports_channel_switch_and_version_scheme_deterministically() {
    let _guard = TEST_EXECUTION_SERIALIZER.blocking_lock();
    let _env = EnvVarGuard::new(&[
        ("AETHERFLOW_PACKAGES_CONFIG", None),
        ("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", None),
    ]);

    // 1. Stable (no switch): AF_UPDATE_CHANNEL=stable, AF_CHANNEL_SWITCH=0, AF_VERSION_SCHEME removed.
    let env_stable = legacy_env(&PackageRunnerRequest {
        action: "install".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: String::new(),
        channel_switch: false,
        ..Default::default()
    });
    assert_eq!(
        env_stable.get("AF_UPDATE_CHANNEL"),
        Some(&Some("stable".to_string()))
    );
    assert_eq!(
        env_stable.get("AF_CHANNEL_SWITCH"),
        Some(&Some("0".to_string()))
    );
    assert_eq!(env_stable.get("AF_VERSION_SCHEME"), Some(&None));

    // 2. Nightly (no switch): AF_UPDATE_CHANNEL=nightly, AF_CHANNEL_SWITCH=0, AF_VERSION_SCHEME=semver.
    let env_nightly = legacy_env(&PackageRunnerRequest {
        action: "update".into(),
        package_id: "sonarr".into(),
        script_name: "installpackage-sonarr".into(),
        update_channel: "nightly".into(),
        channel_switch: false,
        ..Default::default()
    });
    assert_eq!(
        env_nightly.get("AF_UPDATE_CHANNEL"),
        Some(&Some("nightly".to_string()))
    );
    assert_eq!(
        env_nightly.get("AF_CHANNEL_SWITCH"),
        Some(&Some("0".to_string()))
    );
    assert_eq!(
        env_nightly.get("AF_VERSION_SCHEME"),
        Some(&Some("semver".to_string()))
    );

    // 3. Stable -> Nightly switch: AF_UPDATE_CHANNEL=nightly, AF_CHANNEL_SWITCH=1, AF_VERSION_SCHEME=commit.
    let env_to_nightly = legacy_env(&PackageRunnerRequest {
        action: "update".into(),
        package_id: "jellyseerr".into(),
        script_name: "installpackage-jellyseerr".into(),
        update_channel: "nightly".into(),
        channel_switch: true,
        ..Default::default()
    });
    assert_eq!(
        env_to_nightly.get("AF_UPDATE_CHANNEL"),
        Some(&Some("nightly".to_string()))
    );
    assert_eq!(
        env_to_nightly.get("AF_CHANNEL_SWITCH"),
        Some(&Some("1".to_string()))
    );
    assert_eq!(
        env_to_nightly.get("AF_VERSION_SCHEME"),
        Some(&Some("commit".to_string()))
    );

    // 4. Nightly -> Stable switch (leaving nightly): AF_UPDATE_CHANNEL=stable, AF_CHANNEL_SWITCH=1, AF_VERSION_SCHEME=pep440.
    let env_to_stable = legacy_env(&PackageRunnerRequest {
        action: "update".into(),
        package_id: "homeassistant".into(),
        script_name: "installpackage-homeassistant".into(),
        update_channel: "stable".into(),
        channel_switch: true,
        ..Default::default()
    });
    assert_eq!(
        env_to_stable.get("AF_UPDATE_CHANNEL"),
        Some(&Some("stable".to_string()))
    );
    assert_eq!(
        env_to_stable.get("AF_CHANNEL_SWITCH"),
        Some(&Some("1".to_string()))
    );
    assert_eq!(
        env_to_stable.get("AF_VERSION_SCHEME"),
        Some(&Some("pep440".to_string()))
    );
}

#[test]
fn declarative_recipes_are_bypassed_for_nightly_and_channel_switches() {
    let _guard = TEST_EXECUTION_SERIALIZER.blocking_lock();
    let _env = EnvVarGuard::new(&[
        ("AETHERFLOW_ENABLE_RUST_PACKAGES", Some("1")),
        ("AETHERFLOW_FORCE_BASH_PACKAGES", None),
    ]);

    // Stable non-switching netdata uses declarative Rust recipe when enabled.
    assert_eq!(
        select_package_engine_for_channel("netdata", "stable", false),
        PackageEngineMode::DeclarativeRust
    );
    assert_eq!(
        select_package_engine_for_channel("netdata", "", false),
        PackageEngineMode::DeclarativeRust
    );
    // Nightly netdata MUST fall back to legacy bash script.
    assert_eq!(
        select_package_engine_for_channel("netdata", "nightly", false),
        PackageEngineMode::LegacyBashFallback
    );
    // Leaving nightly (channel_switch=true) MUST also fall back to legacy bash script.
    assert_eq!(
        select_package_engine_for_channel("netdata", "stable", true),
        PackageEngineMode::LegacyBashFallback
    );
}

#[tokio::test]
async fn handle_package_refuses_undeclared_nightly_and_invalid_channel_requests() {
    let _guard = TEST_EXECUTION_SERIALIZER.lock().await;
    let _env = EnvVarGuard::new(&[
        ("AETHERFLOW_PACKAGES_CONFIG", None),
        ("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", None),
    ]);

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
}
