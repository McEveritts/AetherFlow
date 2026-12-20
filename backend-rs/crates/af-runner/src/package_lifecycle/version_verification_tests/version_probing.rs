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
fn test_piped_live_probe_three_components() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-piped-runner-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    let init_repo = |dir: &Path| -> String {
        std::fs::create_dir_all(dir).unwrap();
        let _ = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(dir)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "t@e.com"])
            .current_dir(dir)
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "T"])
            .current_dir(dir)
            .output();
        std::fs::write(dir.join("f"), "c").unwrap();
        let _ = std::process::Command::new("git")
            .args(["add", "f"])
            .current_dir(dir)
            .output();
        let _ = std::process::Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(dir)
            .output();
        let out = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .to_ascii_lowercase()
    };

    let fe = init_repo(&temp_dir.join("opt/piped/frontend"));
    let be = init_repo(&temp_dir.join("opt/piped/backend"));
    let pr = init_repo(&temp_dir.join("opt/piped/proxy"));

    let live = probe_live_runtime_version("piped", &env_cfg);
    assert_eq!(
        live,
        LiveRuntimeProbeOutcome::Verified(format!("frontend:{fe},backend:{be},proxy:{pr}"))
    );

    let receipt_path = temp_dir.join("opt/piped/.af-version");
    std::fs::write(
        &receipt_path,
        format!("frontend:{fe},backend:{be},proxy:{pr}"),
    )
    .unwrap();
    let verified = resolve_verified_installed_version("piped", &env_cfg);
    assert_eq!(
        verified,
        Some(format!("frontend:{fe},backend:{be},proxy:{pr}"))
    );

    // Mismatched receipt
    std::fs::write(
        &receipt_path,
        format!("frontend:{fe},backend:0000000000000000000000000000000000000000,proxy:{pr}"),
    )
    .unwrap();
    let verified_mismatch = resolve_verified_installed_version("piped", &env_cfg);
    assert_eq!(verified_mismatch, None);

    let _ = std::fs::remove_dir_all(&temp_dir);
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

#[test]
fn test_run_bounded_probe_command_kills_descendants_and_times_out() {
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "sleep 30"]);

    let start = std::time::Instant::now();
    let res = run_bounded_probe_command(&mut cmd, Duration::from_millis(150));
    let elapsed = start.elapsed();

    assert!(res.is_err(), "Hanging command must time out");
    let err_msg = res.unwrap_err();
    assert!(
        err_msg.contains("timed out"),
        "Error must mention timeout: {}",
        err_msg
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "Command timeout took {:?}, expected < 2s",
        elapsed
    );

    let mut echo_cmd = std::process::Command::new("echo");
    echo_cmd.arg("hello-probe");
    let echo_res = run_bounded_probe_command(&mut echo_cmd, Duration::from_secs(2));
    assert!(echo_res.is_ok());
    let output = echo_res.unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "hello-probe"
    );
}

#[test]
fn test_has_independent_runtime_evidence_rejects_only_lockfile() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-lock-evidence-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    // Create directory /opt/lockpkg with only .af-version and anything.lock
    let opt_dir = temp_dir.join("opt/lockpkg");
    std::fs::create_dir_all(&opt_dir).unwrap();
    std::fs::write(opt_dir.join(".af-version"), b"1.0.0\n").unwrap();
    std::fs::write(opt_dir.join("anything.lock"), b"lockfile").unwrap();
    std::fs::write(opt_dir.join("install.log"), b"logs").unwrap();
    std::fs::write(opt_dir.join("data.tmp"), b"temporary").unwrap();

    let has_evidence = has_independent_runtime_evidence("lockpkg", &env_cfg);
    assert!(
        !has_evidence,
        "has_independent_runtime_evidence must reject directory containing only .af-version, anything.lock, and data files"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_run_bounded_probe_command_cancellable_cancels_promptly() {
    let mut cmd = std::process::Command::new("sleep");
    cmd.arg("10");
    let start = std::time::Instant::now();
    let mut checks = 0;
    let res = run_bounded_probe_command_cancellable(&mut cmd, Duration::from_secs(5), || {
        checks += 1;
        checks >= 2
    });
    assert!(res.is_err());
    assert_eq!(res.unwrap_err(), "probe command cancelled");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "Cancellation must terminate immediately"
    );
}

#[test]
fn test_run_bounded_probe_command_cancellable_grandchild_pipe_does_not_hang() {
    // Child spawns detached/background grandchild that holds stdout/stderr open
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "(sleep 30) & echo finished-parent"]);

    let start = std::time::Instant::now();
    let res = run_bounded_probe_command_cancellable(&mut cmd, Duration::from_millis(500), || false);
    let elapsed = start.elapsed();

    assert!(res.is_ok(), "Command should succeed: {:?}", res);
    let output = res.unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("finished-parent"));
    assert!(
        elapsed < Duration::from_millis(1000),
        "Probe with open grandchild pipe must return in < 1s without hanging on pipe join, took {:?}",
        elapsed
    );

    // Test timeout case with grandchild holding pipes
    let mut hang_cmd = std::process::Command::new("sh");
    hang_cmd.args(["-c", "(sleep 30) & sleep 10"]);
    let start2 = std::time::Instant::now();
    let hang_res =
        run_bounded_probe_command_cancellable(&mut hang_cmd, Duration::from_millis(200), || false);
    let elapsed2 = start2.elapsed();
    assert!(hang_res.is_err());
    assert!(hang_res.unwrap_err().contains("timed out"));
    assert!(
        elapsed2 < Duration::from_millis(1000),
        "Timeout probe with grandchild pipe must return in < 1s, took {:?}",
        elapsed2
    );

    // Test cancellation case with grandchild holding pipes
    let mut cancel_cmd = std::process::Command::new("sh");
    cancel_cmd.args(["-c", "(sleep 30) & sleep 10"]);
    let start3 = std::time::Instant::now();
    let cancel_res =
        run_bounded_probe_command_cancellable(&mut cancel_cmd, Duration::from_secs(5), || true);
    let elapsed3 = start3.elapsed();
    assert!(cancel_res.is_err());
    assert_eq!(cancel_res.unwrap_err(), "probe command cancelled");
    assert!(
        elapsed3 < Duration::from_millis(1000),
        "Cancelled probe with grandchild pipe must return in < 1s, took {:?}",
        elapsed3
    );
}

#[test]
fn test_has_independent_runtime_evidence_systemd_reset_and_interpreter_checks() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-systemd-audit-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    let systemd_dir = temp_dir.join("etc/systemd/system");
    std::fs::create_dir_all(&systemd_dir).unwrap();
    let unit_file = systemd_dir.join("testpkg.service");

    // Finding 4a: ExecStart=/bin/true followed by empty ExecStart= reset must be REJECTED
    std::fs::write(&unit_file, b"[Service]\nExecStart=/bin/true\nExecStart=\n").unwrap();
    assert!(
        !has_independent_runtime_evidence("testpkg", &env_cfg),
        "Service with ExecStart reset by empty ExecStart= must be rejected"
    );

    // Finding 4b: ExecStart=/bin/sh with nonexistent script must be REJECTED
    std::fs::write(
        &unit_file,
        b"[Service]\nExecStart=/bin/sh /opt/testpkg/missing_script.sh\n",
    )
    .unwrap();
    assert!(
        !has_independent_runtime_evidence("testpkg", &env_cfg),
        "Service using shell interpreter with nonexistent script path must be rejected"
    );

    // Finding 4c: Shell interpreter with EXISTING regular script file must be ACCEPTED
    let script_path = temp_dir.join("opt/testpkg/real_script.sh");
    std::fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    std::fs::write(&script_path, b"#!/bin/sh\necho ok\n").unwrap();
    std::fs::write(
        &unit_file,
        b"[Service]\nExecStart=/bin/sh /opt/testpkg/real_script.sh\n",
    )
    .unwrap();
    assert!(
        has_independent_runtime_evidence("testpkg", &env_cfg),
        "Service using shell interpreter with existing regular script file must be accepted"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_run_bounded_probe_command_waitid_eperm_zombie_fallback_kills_descendants() {
    if run_in_isolated_subprocess(
        "package_lifecycle::version_verification_tests::version_probing::test_run_bounded_probe_command_waitid_eperm_zombie_fallback_kills_descendants",
        "AF_WAITID_EPERM_TEST_CHILD",
    ) {
        return;
    }
    let _eperm_guard = InjectWaitidEpermGuard::enable();

    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "(sleep 30) & exit 0"]);

    let start = std::time::Instant::now();
    let res = run_bounded_probe_command_cancellable(&mut cmd, Duration::from_secs(5), || false);
    drop(_eperm_guard);

    assert!(
        res.is_ok(),
        "Probe command should succeed under injected waitid EPERM: {:?}",
        res
    );
    let out = res.unwrap();
    assert!(out.status.success());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "Zombie fallback and PG cleanup must complete promptly without hanging on descendant"
    );
}

#[test]
fn test_probe_live_runtime_version_apt_uses_dpkg_status_and_update_package() {
    let _env_lock = crate::ENV_TEST_MUTEX.blocking_lock();
    use std::os::unix::fs::PermissionsExt;

    let scratch =
        std::env::temp_dir().join(format!("af-test-apt-live-probe-{}", uuid::Uuid::new_v4()));
    let bin_dir = scratch.join("usr/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(scratch.join("var/lib/quassel")).unwrap();

    // Decoy quasselcore binary returning bare upstream version without Debian epoch/revision
    let decoy = bin_dir.join("quasselcore");
    std::fs::write(&decoy, "#!/bin/sh\necho 'Quassel IRC: 0.14.0'\n").unwrap();
    std::fs::set_permissions(&decoy, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Synthetic dpkg-query reporting full Debian versions for update_package targets
    let dpkg_shim = bin_dir.join("dpkg-query");
    std::fs::write(
        &dpkg_shim,
        r#"#!/bin/sh
pkg=""
for a in "$@"; do pkg="$a"; done
case "$pkg" in
    quassel-core) echo "installed 1:0.14.0-1+deb12u1" ;;
    wireguard-tools) echo "installed 1.0.20210914-1.1+b1" ;;
    wireguard) echo "installed 1.0.20210914-1" ;;
    jellyfin) echo "config-files 10.10.3+deb12" ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&dpkg_shim, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&scratch);

    // 1. quassel queries quassel-core via dpkg-query (NOT decoy quasselcore binary)
    assert_eq!(
        probe_live_runtime_version("quassel", &env_cfg),
        LiveRuntimeProbeOutcome::Verified("1:0.14.0-1+deb12u1".to_string())
    );

    // 2. Legacy stripped receipt ("0.14.0") stays compatible while returning live full Debian version
    std::fs::write(scratch.join("var/lib/quassel/.af-version"), "0.14.0\n").unwrap();
    assert_eq!(
        resolve_verified_installed_version("quassel", &env_cfg).as_deref(),
        Some("1:0.14.0-1+deb12u1")
    );

    // 3. wireguard queries wireguard-tools (NOT wireguard metapackage)
    assert_eq!(
        probe_live_runtime_version("wireguard", &env_cfg),
        LiveRuntimeProbeOutcome::Verified("1.0.20210914-1.1+b1".to_string())
    );

    // 4. Non-installed dpkg state (config-files) fails closed
    assert!(matches!(
        probe_live_runtime_version("jellyfin", &env_cfg),
        LiveRuntimeProbeOutcome::Failed(_)
    ));

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn vendor_unit_dropins_written_by_installers_are_runtime_targets() {
    let scratch =
        std::env::temp_dir().join(format!("af-test-vendor-dropins-{}", uuid::Uuid::new_v4()));
    let root = scratch.as_path();
    let env_cfg = crate::PackageExecutionEnv::isolated(root);
    for (package, unit, dropin) in [
        (
            "collabora",
            "coolwsd.service",
            "etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf",
        ),
        (
            "pufferpanel",
            "pufferpanel.service",
            "etc/systemd/system/pufferpanel.service.d/20-aetherflow.conf",
        ),
    ] {
        let path = root.join(dropin);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"[Service]\n").unwrap();
        let targets = crate::package_lifecycle::runtime_targets::candidate_runtime_targets(
            package,
            &[unit.into()],
            &env_cfg,
        );
        assert!(
            targets.iter().any(|(candidate, _)| candidate == &path),
            "{package}: {dropin}"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}
