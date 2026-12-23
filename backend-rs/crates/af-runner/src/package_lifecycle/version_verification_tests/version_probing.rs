use super::*;

#[test]
fn test_stale_af_version_receipt_against_older_live_runtime_fails_certification() {
    let _env_lock = crate::ENV_TEST_MUTEX.blocking_lock();
    let env_cfg = crate::PackageExecutionEnv::default();
    let target = "2.5.0";

    // Scenario 1: Stale .af-version receipt was written with "2.5.0" (matching target),
    // but the live runtime probe still returns older "2.4.0".
    // Certification MUST fail because live runtime and receipt disagree.
    let live_probe = |_pkg: &str, _env: &crate::PackageExecutionEnv| {
        LiveRuntimeProbeOutcome::Verified("2.4.0".to_string())
    };
    let receipt_probe = |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("2.5.0".to_string());

    let resolved = resolve_verified_installed_version_with_prober(
        "sonarr",
        &env_cfg,
        live_probe,
        receipt_probe,
    );
    assert_eq!(
        resolved, None,
        "Disagreement between live probe (2.4.0) and receipt (2.5.0) must reject receipt as stale"
    );

    let matches_target = resolved
        .as_deref()
        .map(|ver| af_release::lifecycle::versions_match_target(ver, target))
        .unwrap_or(false);
    assert!(!matches_target, "Certification must fail on stale receipt!");

    // Scenario 2: Live git rev-parse HEAD returns older commit while receipt claims new commit
    let live_git = |_pkg: &str, _env: &crate::PackageExecutionEnv| {
        LiveRuntimeProbeOutcome::Verified("1111111111111111".to_string())
    };
    let receipt_git =
        |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("2222222222222222".to_string());
    let resolved_git =
        resolve_verified_installed_version_with_prober("lidarr", &env_cfg, live_git, receipt_git);
    assert_eq!(
        resolved_git, None,
        "Disagreement between live git commit and receipt must reject certification"
    );

    // Scenario 3: When live probe and receipt agree on "2.5.0", certification passes
    let live_ok = |_pkg: &str, _env: &crate::PackageExecutionEnv| {
        LiveRuntimeProbeOutcome::Verified("2.5.0".to_string())
    };
    let receipt_ok = |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("2.5.0".to_string());
    let resolved_ok =
        resolve_verified_installed_version_with_prober("sonarr", &env_cfg, live_ok, receipt_ok);
    assert_eq!(resolved_ok, Some("2.5.0".to_string()));
    assert!(af_release::lifecycle::versions_match_target(
        resolved_ok.as_deref().unwrap(),
        target
    ));

    // Scenario 4: When no live runtime probe is available, .af-version alone is rejected without independent runtime evidence, and accepted with evidence
    let live_none =
        |_pkg: &str, _env: &crate::PackageExecutionEnv| LiveRuntimeProbeOutcome::NotConfigured;
    let receipt_only = |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("2.5.0".to_string());
    let resolved_none = resolve_verified_installed_version_with_prober(
        "custompkg",
        &env_cfg,
        live_none,
        receipt_only,
    );
    assert_eq!(
        resolved_none, None,
        "Without independent runtime evidence on disk, receipt-only certification must be rejected"
    );

    let temp_dir_sc4 =
        std::env::temp_dir().join(format!("af-test-sc4-evidence-{}", uuid::Uuid::new_v4()));
    let mut env_cfg_sc4 = crate::PackageExecutionEnv::default();
    env_cfg_sc4.fs_root = Some(temp_dir_sc4.clone());
    let payload_file = temp_dir_sc4.join("opt/custompkg/app.bin");
    std::fs::create_dir_all(payload_file.parent().unwrap()).unwrap();
    std::fs::write(&payload_file, b"runtime-payload").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&payload_file, std::fs::Permissions::from_mode(0o755));
    }

    let resolved_with_evidence = resolve_verified_installed_version_with_prober(
        "custompkg",
        &env_cfg_sc4,
        live_none,
        receipt_only,
    );
    assert_eq!(
        resolved_with_evidence,
        Some("2.5.0".to_string()),
        "With independent runtime evidence on disk, receipt is accepted"
    );
    let _ = std::fs::remove_dir_all(&temp_dir_sc4);

    // Scenario 5: Configured live probe fails -> certification MUST fail even if .af-version matches target
    let live_failed = |_pkg: &str, _env: &crate::PackageExecutionEnv| {
        LiveRuntimeProbeOutcome::Failed("Probe timeout or binary missing".to_string())
    };
    let receipt_matches = |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("2.5.0".to_string());
    let resolved_failed = resolve_verified_installed_version_with_prober(
        "invidious",
        &env_cfg,
        live_failed,
        receipt_matches,
    );
    assert_eq!(
        resolved_failed, None,
        "Failed live probe must fail-closed and NEVER fall back to receipt"
    );
}

#[test]
fn test_catalog_loading_failure_fails_closed_without_certifying_af_version() {
    if run_in_isolated_subprocess(
        "package_lifecycle::version_verification_tests::version_probing::test_catalog_loading_failure_fails_closed_without_certifying_af_version",
        "AF_CATALOG_FAIL_CLOSED_TEST_CHILD",
    ) {
        return;
    }
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-catalog-fail-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let malformed_cfg = temp_dir.join("bad_packages.json");
    std::fs::write(&malformed_cfg, "{ this is not valid json }").unwrap();

    // Point AF_PACKAGES_CONFIG to the malformed file
    let mut env_vars = ScopedEnvVars::new();
    env_vars.remove("AETHERFLOW_PACKAGES_CONFIG");
    env_vars.set("AF_PACKAGES_CONFIG", &malformed_cfg);

    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    // Probe live runtime version: must return Failed(...)
    let outcome = probe_live_runtime_version("sonarr", &env_cfg);
    match &outcome {
        LiveRuntimeProbeOutcome::Failed(reason) => {
            assert!(
                reason.contains("Failed to load package definition"),
                "Expected failure reason about package definition, got: {}",
                reason
            );
        }
        other => panic!("Expected LiveRuntimeProbeOutcome::Failed, got: {:?}", other),
    }

    // Even if .af-version receipt is present with target version "3.0.0", certification MUST fail (return None)
    let receipt_probe = |_pkg: &str, _env: &crate::PackageExecutionEnv| Some("3.0.0".to_string());
    let certified = resolve_verified_installed_version_with_prober(
        "sonarr",
        &env_cfg,
        |_pkg, _env| outcome.clone(),
        receipt_probe,
    );
    assert_eq!(
        certified, None,
        "Catalog failure must fail closed and refuse to certify .af-version"
    );

    drop(env_vars);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
