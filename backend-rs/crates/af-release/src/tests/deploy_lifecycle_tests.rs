use super::{
    build_synthetic_release_tarball, legacy_completed_manifest, seed_valid_sqlite_db,
    MockArtifactProvider, MockHealthProber, MockLifecycle, TempSandbox,
};
use crate::*;
use af_models::SelfUpdateRequest;
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use tar::EntryType;

#[cfg(unix)]
#[test]
fn missing_frontend_assets_stop_deploy_before_cutover() {
    let sb = TempSandbox::new("frontend-no-cutover");
    let cfg = ReleaseConfig::for_root(sb.path());
    seed_valid_sqlite_db(&cfg.host_data_dir.join(&cfg.sqlite_db), "synthetic state");
    let previous = cfg.releases_dir.join("previous");
    fs::create_dir_all(&previous).unwrap();
    std::os::unix::fs::symlink(&previous, &cfg.current_link).unwrap();

    let archive = sb.path().join("missing-frontend.tar.gz");
    let (_, manifest) = build_synthetic_release_tarball(
        &archive,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"synthetic api", EntryType::Regular),
            (".version", b"v4.0.0\n", EntryType::Regular),
        ],
    );
    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.0.0".to_string()),
        archive_source: archive,
        manifest_content: manifest,
    };
    let lifecycle = MockLifecycle::default();
    let engine = ReleaseEngine::new(
        cfg.clone(),
        provider,
        lifecycle.clone(),
        MockHealthProber::new(vec![]),
    );
    let err = engine.execute(&ReleaseOptions::default()).unwrap_err();
    assert!(matches!(err, ReleaseError::ArtifactVerification(_)));
    assert_eq!(fs::read_link(&cfg.current_link).unwrap(), previous);
    assert!(!lifecycle
        .recorded_calls()
        .iter()
        .any(|call| call == "restart_units"));
    let recovery = RecoveryState::load(&cfg.releases_dir).unwrap().unwrap();
    assert_eq!(recovery.phase, ReleasePhase::Failed);
    assert!(!recovery.candidate_release.unwrap().exists());
}

#[cfg(unix)]
#[test]
fn healthy_old_runtime_triggers_rollback_instead_of_completion() {
    let sandbox = TempSandbox::new("stale-runtime");
    let mut config = ReleaseConfig::for_root(sandbox.path());
    config.health_interval = Duration::ZERO;
    seed_valid_sqlite_db(
        &config.data_dir.join("aetherflow.sqlite"),
        "preserve-live-data",
    );
    let previous = config.releases_dir.join("previous");
    fs::create_dir_all(&previous).unwrap();
    fs::write(previous.join("aetherflow-api"), b"old").unwrap();
    fs::write(previous.join(".version"), "v4.0.0-old").unwrap();
    std::os::unix::fs::symlink(&previous, &config.current_link).unwrap();
    let archive = sandbox.path().join("release.tar.gz");
    let (_, manifest) = build_synthetic_release_tarball(
        &archive,
        &config.artifact_name,
        &[
            ("aetherflow-api", b"new", EntryType::Regular),
            (".version", b"v4.0.0-new", EntryType::Regular),
            (
                "web/dist/index.html",
                b"synthetic test index",
                EntryType::Regular,
            ),
            (
                "web/dist/app.wasm",
                b"synthetic test wasm",
                EntryType::Regular,
            ),
        ],
    );
    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.0.0-new".to_string()),
        archive_source: archive,
        manifest_content: manifest,
    };
    let lifecycle = MockLifecycle {
        stale_identity: true,
        ..Default::default()
    };
    let prober = MockHealthProber::new(vec![
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        }),
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        }),
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        }),
    ]);
    let engine = ReleaseEngine::new(config.clone(), provider, lifecycle, prober);
    let result = engine.execute(&ReleaseOptions {
        command: ReleaseCommand::Deploy,
        channel: ReleaseChannel::Nightly,
        dry_run: false,
        offline: false,
        from_source: false,
    });
    assert!(matches!(
        result,
        Err(ReleaseError::RolledBackAfterProbeFailure { .. })
    ));
    assert_eq!(fs::read_link(&config.current_link).unwrap(), previous);
    let recovery = RecoveryState::load(&config.releases_dir).unwrap().unwrap();
    assert_eq!(recovery.phase, ReleasePhase::Complete);
    assert!(recovery.last_error.unwrap().contains("old executable"));
}

#[test]
fn test_full_deploy_lifecycle_and_housekeeping_pruning() {
    let sb = TempSandbox::new("full-deploy");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.max_releases = 2;
    cfg.health_interval = Duration::from_millis(1);

    // Seed live database at a non-FHS legacy path referenced via ENV_FILE
    let custom_db = sb
        .path()
        .join("opt/AetherFlow/backend/data/aetherflow.sqlite");
    seed_valid_sqlite_db(&custom_db, "live-v3-data");
    fs::create_dir_all(&cfg.env_dir).unwrap();
    fs::write(
        &cfg.host_env_file,
        format!("DB_PATH={}\n", custom_db.display()),
    )
    .unwrap();

    // Pre-install a custom aetherflow-api.service unit to verify Stage 3 does NOT overwrite it
    fs::create_dir_all(&cfg.systemd_units_dst).unwrap();
    let existing_api_unit = cfg.systemd_units_dst.join("aetherflow-api.service");
    fs::write(&existing_api_unit, "# Custom ReadWritePaths preserved\n").unwrap();

    let tar_path = sb.path().join("release.tar.gz");
    let (_, manifest) = build_synthetic_release_tarball(
        &tar_path,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"rust-v4-binary", EntryType::Regular),
            (".version", b"v4.0.0\n", EntryType::Regular),
            (
                "web/dist/index.html",
                b"synthetic test index",
                EntryType::Regular,
            ),
            (
                "web/dist/app.wasm",
                b"synthetic test wasm",
                EntryType::Regular,
            ),
            (
                "deploy/systemd/aetherflow-api.service",
                b"# Packaged API unit\n",
                EntryType::Regular,
            ),
            (
                "deploy/systemd/aetherflow-runner.service",
                b"# Packaged Runner unit\n",
                EntryType::Regular,
            ),
        ],
    );

    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.0.0".to_string()),
        archive_source: tar_path,
        manifest_content: manifest,
    };
    let lifecycle = MockLifecycle::default();
    let prober = MockHealthProber::new(vec![
        Ok(HealthCheckAttempt {
            http_status: 503,
            body: r#"{"status":"starting"}"#.to_string(),
        }),
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"database":"ok","redis":"disabled","status":"ready","uptime":"0.1s"}"#
                .to_string(),
        }),
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        }),
        Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        }),
    ]);

    let engine = ReleaseEngine::new(cfg.clone(), provider, lifecycle.clone(), prober);
    let opts = ReleaseOptions {
        command: ReleaseCommand::Deploy,
        channel: ReleaseChannel::Stable,
        dry_run: false,
        offline: false,
        from_source: false,
    };

    // Deploy 1
    let out1 = match engine.execute(&opts).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy outcome"),
    };
    assert_eq!(out1.release_tag, "v4.0.0");
    assert!(out1.snapshot.created);
    assert_eq!(out1.health_status.as_deref(), Some("ready"));
    // Verify Stage 0 did NOT copy custom_db into FHS data_dir since resolved DB was elsewhere
    assert!(!cfg.host_data_dir.join(&cfg.sqlite_db).exists());
    // Verify existing systemd unit was preserved while missing runner unit was installed
    assert_eq!(
        fs::read_to_string(&existing_api_unit).unwrap(),
        "# Custom ReadWritePaths preserved\n"
    );
    assert!(cfg
        .systemd_units_dst
        .join("aetherflow-runner.service")
        .is_file());

    let completed_state = RecoveryState::load(&cfg.releases_dir).unwrap().unwrap();
    let legacy_state = legacy_completed_manifest(&completed_state);
    let legacy_bytes = serde_json::to_vec_pretty(&legacy_state).unwrap();
    let state_path = RecoveryState::state_file_path(&cfg.releases_dir);
    fs::write(&state_path, &legacy_bytes).unwrap();
    let legacy_status = engine.inspect_status().unwrap();
    let loaded_state = legacy_status.recovery_state.unwrap();
    assert_eq!(loaded_state.phase, ReleasePhase::Complete);
    assert_eq!(loaded_state.started_at, completed_state.updated_at);
    assert_eq!(
        loaded_state.candidate_release,
        completed_state.candidate_release
    );
    assert_eq!(loaded_state.snapshot_path, completed_state.snapshot_path);
    assert!(!loaded_state.is_unfinished());
    assert_eq!(fs::read(&state_path).unwrap(), legacy_bytes);

    // Deploy 2 & Deploy 3 to trigger Stage 5 pruning (max_releases = 2)
    let out2 = match engine.execute(&opts).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy outcome"),
    };
    let out3 = match engine.execute(&opts).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy outcome"),
    };

    assert_eq!(out3.pruned_releases.len(), 1);
    assert!(
        !out1.release_dir.exists(),
        "oldest release should be pruned"
    );
    assert!(
        out2.release_dir.exists(),
        "previous release must be protected from pruning"
    );
    assert!(
        out3.release_dir.exists(),
        "current release must be protected from pruning"
    );

    let status = engine.inspect_status().unwrap();
    assert_eq!(status.current_version.as_deref(), Some("v4.0.0"));
    assert_eq!(status.recovery_state.unwrap().phase, ReleasePhase::Complete);
    let canonical_state: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(canonical_state["phase"], "complete");
    assert!(canonical_state["started_at"].as_str().is_some());
    assert!(canonical_state.get("source").is_none());
}
#[test]
fn deployment_remains_complete_when_pruning_an_old_release_fails() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let sandbox = TempSandbox::new("deploy-prune-failure");
    let mut config = ReleaseConfig::for_root(sandbox.path());
    config.max_releases = 1;
    let dry_run_config = config.with_dry_run(true);
    let removable = dry_run_config.releases_dir.join("1");
    let blocked = dry_run_config.releases_dir.join("2");
    fs::create_dir_all(&removable).unwrap();
    fs::create_dir_all(&blocked).unwrap();
    fs::write(blocked.join("old-binary"), b"old release").unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o500)).unwrap();

    let engine = ReleaseEngine::new(
        config,
        MockArtifactProvider {
            resolved_tag: Err("offline fixture must not resolve a release".into()),
            archive_source: sandbox.path().join("unused.tar.gz"),
            manifest_content: String::new(),
        },
        MockLifecycle::default(),
        MockHealthProber::new(vec![]),
    );
    let deployment = engine.execute(&ReleaseOptions {
        command: ReleaseCommand::Deploy,
        channel: ReleaseChannel::Stable,
        dry_run: true,
        offline: true,
        from_source: false,
    });
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();

    let ReleaseOutcome::Deploy(report) = deployment.unwrap() else {
        panic!("expected deploy outcome");
    };
    assert_eq!(report.pruned_releases, vec![removable]);
    assert!(blocked.join("old-binary").is_file());
    assert_eq!(
        read_current_link_target(&dry_run_config.current_link),
        Some(report.release_dir)
    );
    let recovery = RecoveryState::load(&dry_run_config.releases_dir)
        .unwrap()
        .unwrap();
    assert_eq!(recovery.phase, ReleasePhase::Complete);
    assert!(!recovery.is_unfinished());
    let log = fs::read_to_string(dry_run_config.log_file).unwrap();
    assert!(log.contains("Release retention cleanup can be retried"));
}

#[test]
fn test_regression_native_recovery_still_requires_started_at() {
    let sandbox = TempSandbox::new("missing-recovery-start");
    for phase in [
        "stage0_fhs_layout",
        "stage1_scaffold",
        "stage1_5_snapshot",
        "stage2_symlink_swap",
        "stage3_health_probe",
        "stage4_rollback",
        "stage5_cleanup",
        "stage6_migrate_systemd",
        "complete",
        "failed",
        "unknown",
    ] {
        let state = RecoveryState::new(ReleaseCommand::Deploy, ReleaseChannel::Nightly, false);
        let mut payload = serde_json::to_value(state).unwrap();
        payload["phase"] = serde_json::json!(phase);
        payload.as_object_mut().unwrap().remove("started_at");
        fs::write(
            RecoveryState::state_file_path(sandbox.path()),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
        assert!(
            RecoveryState::load(sandbox.path()).is_err(),
            "phase={phase}"
        );
    }
}

#[test]
fn test_regression_legacy_completed_manifest_requires_valid_completion_time() {
    let sandbox = TempSandbox::new("invalid-legacy-completion");
    let state = RecoveryState::new(ReleaseCommand::Deploy, ReleaseChannel::Nightly, false);
    for timestamp in [
        None,
        Some(serde_json::json!(null)),
        Some(serde_json::json!(42)),
        Some(serde_json::json!("not-a-timestamp")),
    ] {
        let mut payload = legacy_completed_manifest(&state);
        if let Some(timestamp) = timestamp {
            payload["updated_at"] = timestamp;
        } else {
            payload.as_object_mut().unwrap().remove("updated_at");
        }
        fs::write(
            RecoveryState::state_file_path(sandbox.path()),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
        assert!(RecoveryState::load(sandbox.path()).is_err());
    }
    for (field, value) in [
        ("command", serde_json::json!("rollback")),
        ("dry_run", serde_json::json!(true)),
        ("started_at", serde_json::json!(null)),
    ] {
        let mut payload = legacy_completed_manifest(&state);
        payload[field] = value;
        fs::write(
            RecoveryState::state_file_path(sandbox.path()),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
        assert!(
            RecoveryState::load(sandbox.path()).is_err(),
            "field={field}"
        );
    }
}
#[test]
fn test_dry_run_offline_never_touches_host_or_restarts_systemd() {
    let sb = TempSandbox::new("dry-run-offline");
    let cfg = ReleaseConfig::for_root(sb.path());
    let host_db = cfg.host_data_dir.join(&cfg.sqlite_db);
    seed_valid_sqlite_db(&host_db, "production-data");

    let provider = MockArtifactProvider {
        resolved_tag: Err("network should not be called in offline dry-run".to_string()),
        archive_source: PathBuf::new(),
        manifest_content: String::new(),
    };
    let lifecycle = MockLifecycle::default();
    let prober = MockHealthProber::new(vec![]);

    let engine = ReleaseEngine::new(cfg.clone(), provider, lifecycle.clone(), prober);
    let opts = ReleaseOptions::parse_args(
        [
            "deploy",
            "--dry-run",
            "--offline",
            "--channel",
            "experimental",
        ],
        ReleaseChannel::Stable,
    )
    .unwrap();

    let report = match engine.execute(&opts).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy report"),
    };

    assert!(report.dry_run);
    assert!(report.offline);
    let expected_dryrun_version = format!(
        "{}-dryrun",
        crate::runtime::runtime_identity().version.trim()
    );
    assert_eq!(report.release_tag, expected_dryrun_version);
    assert_eq!(report.channel, ReleaseChannel::Nightly);
    assert!(report.release_dir.starts_with(&cfg.dry_run_root));
    assert!(report.current_link.starts_with(&cfg.dry_run_root));
    for path in [
        "aetherflow-api",
        "bin/af",
        "bin/speedtest-backend",
        "plugins/telemetry-inspector/backend/hooks/start.sh",
    ] {
        let contents = fs::read_to_string(report.release_dir.join(path)).unwrap();
        assert!(contents.contains("Offline dry-run placeholder"), "{path}");
    }
    assert!(
        !report.release_dir.join("af").exists(),
        "offline dry-run should not duplicate root af"
    );
    assert!(
        !report.release_dir.join("speedtest-backend").exists(),
        "offline dry-run should not duplicate root speedtest-backend"
    );
    assert!(report
        .release_dir
        .join("plugins/telemetry-inspector/plugin.manifest.json")
        .is_file());
    let index = fs::read_to_string(report.release_dir.join("web/dist/index.html")).unwrap();
    assert!(index.contains("Offline dry-run placeholder"));
    let wasm =
        fs::symlink_metadata(report.release_dir.join("web/dist/dry-run-placeholder.wasm")).unwrap();
    assert!(wasm.is_file());
    assert_eq!(
        wasm.len(),
        0,
        "dry-run WASM must not pass release validation"
    );
    assert!(
        !cfg.current_link.exists(),
        "production current_link must remain untouched"
    );
    assert!(
        !lifecycle
            .recorded_calls()
            .iter()
            .any(|c| c == "restart_units"),
        "dry-run must never restart systemd units"
    );
}

#[test]
fn test_unsupported_from_source_and_offline_validation() {
    let err_offline =
        ReleaseOptions::parse_args(["deploy", "--offline"], ReleaseChannel::Stable).unwrap_err();
    assert_eq!(err_offline.exit_code(), ExitCode::ConfigurationOrUsageError);

    let err_source =
        ReleaseOptions::parse_args(["deploy", "--from-source"], ReleaseChannel::Stable)
            .unwrap_err();
    assert!(is_unsupported_error(&err_source));
    assert_eq!(err_source.exit_code(), ExitCode::ConfigurationOrUsageError);
}

#[test]
fn test_runner_self_update_contract_validation() {
    // Empty defaults -> deploy + stable
    let req_default = SelfUpdateRequest {
        command: String::new(),
        channel: String::new(),
    };
    let v_default = validate_self_update_request(&req_default).unwrap();
    assert_eq!(v_default.command, ReleaseCommand::Deploy);
    assert_eq!(v_default.channel, ReleaseChannel::Stable);

    // Experimental channel is accepted
    let req_exp = SelfUpdateRequest {
        command: "deploy".to_string(),
        channel: "experimental".to_string(),
    };
    let v_exp = validate_self_update_request(&req_exp).unwrap();
    assert_eq!(v_exp.channel, ReleaseChannel::Nightly);

    // Invalid command / channel preserve exact runner error strings
    let bad_cmd = SelfUpdateRequest {
        command: "destroy".to_string(),
        channel: "stable".to_string(),
    };
    assert_eq!(
        validate_self_update_request(&bad_cmd).unwrap_err().error,
        "invalid self-update command"
    );

    let bad_ch = SelfUpdateRequest {
        command: "deploy".to_string(),
        channel: "beta".to_string(),
    };
    assert_eq!(
        validate_self_update_request(&bad_ch).unwrap_err().error,
        "invalid update channel"
    );
}

// ── Safety Review Regression Tests ──────────────────────────────────────
#[test]
fn stage0_migrates_legacy_v3_slot_current_backend_db_and_env() {
    let sb = TempSandbox::new("v3-slot-migration");
    let cfg = ReleaseConfig::for_root(sb.path());
    fs::create_dir_all(&cfg.releases_dir).unwrap();

    let v3_slot = cfg.releases_dir.join("v3.2.0");
    fs::create_dir_all(v3_slot.join("backend/data")).unwrap();
    seed_valid_sqlite_db(
        &v3_slot.join("backend/data").join(&cfg.sqlite_db),
        "v3-slot-marker",
    );
    fs::write(
        v3_slot.join("backend/.env"),
        "JWT_SECRET=from-v3-slot-secret\n",
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&v3_slot, &cfg.current_link).unwrap();

    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.0.0".to_string()),
        archive_source: PathBuf::new(),
        manifest_content: String::new(),
    };
    let engine = ReleaseEngine::new(
        cfg.clone(),
        provider,
        MockLifecycle::default(),
        MockHealthProber::new(vec![]),
    );

    let resolved = engine.ensure_fhs_layout(&cfg, false).unwrap();
    let fhs_db = cfg.host_data_dir.join(&cfg.sqlite_db);
    assert_eq!(resolved.path, fhs_db);
    assert!(fhs_db.is_file(), "v3 slot SQLite DB must migrate to FHS");

    let conn = Connection::open(&fhs_db).unwrap();
    let marker: String = conn
        .query_row("SELECT marker FROM test_state LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(marker, "v3-slot-marker");

    let env_contents = fs::read_to_string(&cfg.host_env_file).unwrap();
    assert_eq!(env_contents, "JWT_SECRET=from-v3-slot-secret\n");
}
#[test]
fn cli_preflight_blocks_swap_and_post_swap_cli_failure_triggers_unified_rollback() {
    let sb = TempSandbox::new("post-swap-cli-rollback");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.health_retries = 2;
    cfg.health_interval = Duration::from_millis(1);

    let tar_v1 = sb.path().join("release-v1.tar.gz");
    let (_, manifest_v1) = build_synthetic_release_tarball(
        &tar_v1,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"api-v1", EntryType::Regular),
            ("af", b"cli-v1", EntryType::Regular),
            (".version", b"v4.0.0\n", EntryType::Regular),
            ("web/dist/index.html", b"index-v1", EntryType::Regular),
            ("web/dist/app.wasm", b"wasm-v1", EntryType::Regular),
        ],
    );
    let provider_v1 = MockArtifactProvider {
        resolved_tag: Ok("v4.0.0".to_string()),
        archive_source: tar_v1,
        manifest_content: manifest_v1,
    };
    let prober_v1 = MockHealthProber::new(vec![Ok(HealthCheckAttempt {
        http_status: 200,
        body: r#"{"status":"ready"}"#.to_string(),
    })]);
    let engine_v1 = ReleaseEngine::new(
        cfg.clone(),
        provider_v1,
        MockLifecycle::default(),
        prober_v1,
    );
    let opts = ReleaseOptions::default();
    let deploy_v1 = match engine_v1.execute(&opts).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy v1"),
    };
    let af_link = cfg.cli_bin_dir.join("af");
    assert!(
        fs::symlink_metadata(&af_link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "deploy v1 must create CLI symlink"
    );
    assert_eq!(
        fs::read(&af_link).unwrap(),
        b"cli-v1",
        "CLI symlink must resolve to v1 binary"
    );

    // 1. Pre-swap CLI preflight failure when cli_bin_dir is obstructed leaves `current` on v1
    let tar_v2 = sb.path().join("release-v2.tar.gz");
    let (_, manifest_v2) = build_synthetic_release_tarball(
        &tar_v2,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"api-v2", EntryType::Regular),
            ("af", b"cli-v2", EntryType::Regular),
            (".version", b"v4.0.1\n", EntryType::Regular),
            ("web/dist/index.html", b"index-v2", EntryType::Regular),
            ("web/dist/app.wasm", b"wasm-v2", EntryType::Regular),
        ],
    );
    let provider_v2 = MockArtifactProvider {
        resolved_tag: Ok("v4.0.1".to_string()),
        archive_source: tar_v2,
        manifest_content: manifest_v2,
    };

    let mut preflight_cfg = cfg.clone();
    let blocked_bin = sb.path().join("blocked-cli-bin");
    fs::write(&blocked_bin, b"not-a-directory").unwrap();
    preflight_cfg.cli_bin_dir = blocked_bin;
    let preflight_engine = ReleaseEngine::new(
        preflight_cfg,
        provider_v2.clone(),
        MockLifecycle::default(),
        MockHealthProber::new(vec![]),
    );
    let preflight_err = preflight_engine.execute(&opts).unwrap_err();
    assert_eq!(
        read_current_link_target(&cfg.current_link).unwrap(),
        canonicalize_preserve_normal(&deploy_v1.release_dir),
        "CLI preflight failure must abort BEFORE swapping current symlink: {preflight_err}"
    );

    // 2. Post-swap CLI sync failure routes through unified rollback, reverting current and CLI link
    let rollback_prober = MockHealthProber::new(vec![Ok(HealthCheckAttempt {
        http_status: 200,
        body: r#"{"status":"ready"}"#.to_string(),
    })]);
    let rollback_lifecycle = MockLifecycle::default();
    let engine_v2 = ReleaseEngine::new(
        cfg.clone(),
        provider_v2,
        rollback_lifecycle.clone(),
        rollback_prober,
    );
    engine_v2.arm_next_post_swap_cli_sync_failure();
    let err = engine_v2.execute(&opts).unwrap_err();
    match err {
        ReleaseError::RolledBackAfterProbeFailure {
            probe_error,
            reverted_to,
            ..
        } => {
            assert!(probe_error.contains("injected post-swap CLI sync failure"));
            assert_eq!(
                canonicalize_preserve_normal(&reverted_to),
                canonicalize_preserve_normal(&deploy_v1.release_dir)
            );
        }
        other => panic!("expected RolledBackAfterProbeFailure, got {other:?}"),
    }
    assert_eq!(
        read_current_link_target(&cfg.current_link).unwrap(),
        canonicalize_preserve_normal(&deploy_v1.release_dir)
    );
    assert_eq!(fs::read(&af_link).unwrap(), b"cli-v1");
    let recovery = RecoveryState::load(&cfg.releases_dir).unwrap().unwrap();
    assert_eq!(recovery.phase, ReleasePhase::Complete);
    assert!(recovery
        .last_error
        .unwrap()
        .contains("injected post-swap CLI sync failure"));
    assert!(rollback_lifecycle
        .recorded_calls()
        .iter()
        .any(|c| c == "restart_units"));
}

#[test]
fn canonical_bin_and_managed_plugin_archive_deploys_alongside_legacy_root_archive() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("canonical-and-legacy-archives");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.health_retries = 2;
    cfg.health_interval = Duration::from_millis(1);

    // 1. Canonical archive: bin/af, bin/speedtest-backend, and plugins/telemetry-inspector only (no root duplicates).
    let canonical_tar = sb.path().join("canonical-v4.0.0.tar.gz");
    let (_, canonical_manifest) = build_synthetic_release_tarball(
        &canonical_tar,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"api-canonical", EntryType::Regular),
            ("bin/af", b"cli-canonical", EntryType::Regular),
            (
                "bin/speedtest-backend",
                b"speedtest-canonical",
                EntryType::Regular,
            ),
            (".version", b"v4.0.0\n", EntryType::Regular),
            (
                "web/dist/index.html",
                b"<html>canonical</html>",
                EntryType::Regular,
            ),
            ("web/dist/app.wasm", b"\0asm\x01\0\0\0", EntryType::Regular),
            (
                "plugins/telemetry-inspector/plugin.manifest.json",
                b"{\"id\":\"telemetry-inspector\"}\n",
                EntryType::Regular,
            ),
            (
                "plugins/telemetry-inspector/backend/hooks/start.sh",
                b"#!/usr/bin/env bash\nexit 0\n",
                EntryType::Regular,
            ),
            (
                "plugins/telemetry-inspector/backend/runtime.py",
                b"print('ok')\n",
                EntryType::Regular,
            ),
            (
                "plugins/telemetry-inspector/frontend/dist/index.html",
                b"<!doctype html>\n",
                EntryType::Regular,
            ),
        ],
    );

    let engine_canonical = ReleaseEngine::new(
        cfg.clone(),
        MockArtifactProvider {
            resolved_tag: Ok("v4.0.0".to_string()),
            archive_source: canonical_tar,
            manifest_content: canonical_manifest,
        },
        MockLifecycle::default(),
        MockHealthProber::new(vec![Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        })]),
    );

    let deploy_canonical = match engine_canonical
        .execute(&ReleaseOptions::default())
        .unwrap()
    {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected deploy outcome"),
    };

    assert!(!deploy_canonical.release_dir.join("af").exists());
    assert!(!deploy_canonical
        .release_dir
        .join("speedtest-backend")
        .exists());
    for exec_rel in [
        "aetherflow-api",
        "bin/af",
        "bin/speedtest-backend",
        "plugins/telemetry-inspector/backend/hooks/start.sh",
    ] {
        assert_eq!(
            fs::symlink_metadata(deploy_canonical.release_dir.join(exec_rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "expected 0755 on {exec_rel}"
        );
    }
    assert_eq!(
        fs::read_link(cfg.cli_bin_dir.join("af")).unwrap(),
        cfg.current_link.join("bin/af")
    );
    assert_eq!(
        fs::read(cfg.cli_bin_dir.join("af")).unwrap(),
        b"cli-canonical"
    );

    // 2. Legacy root-only archive (no bin/, no plugins/) still deploys cleanly.
    let legacy_tar = sb.path().join("legacy-v4.0.1.tar.gz");
    let (_, legacy_manifest) = build_synthetic_release_tarball(
        &legacy_tar,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"api-legacy", EntryType::Regular),
            ("af", b"cli-legacy", EntryType::Regular),
            ("speedtest-backend", b"speedtest-legacy", EntryType::Regular),
            (".version", b"v4.0.1\n", EntryType::Regular),
            (
                "web/dist/index.html",
                b"<html>legacy</html>",
                EntryType::Regular,
            ),
            ("web/dist/app.wasm", b"\0asm\x01\0\0\0", EntryType::Regular),
        ],
    );

    let engine_legacy = ReleaseEngine::new(
        cfg.clone(),
        MockArtifactProvider {
            resolved_tag: Ok("v4.0.1".to_string()),
            archive_source: legacy_tar,
            manifest_content: legacy_manifest,
        },
        MockLifecycle::default(),
        MockHealthProber::new(vec![Ok(HealthCheckAttempt {
            http_status: 200,
            body: r#"{"status":"ready"}"#.to_string(),
        })]),
    );

    let deploy_legacy = match engine_legacy.execute(&ReleaseOptions::default()).unwrap() {
        ReleaseOutcome::Deploy(r) => r,
        _ => panic!("expected legacy deploy outcome"),
    };

    assert_eq!(
        fs::read_link(cfg.cli_bin_dir.join("af")).unwrap(),
        cfg.current_link.join("af")
    );
    assert_eq!(fs::read(cfg.cli_bin_dir.join("af")).unwrap(), b"cli-legacy");
    assert!(deploy_legacy
        .release_dir
        .join("speedtest-backend")
        .is_file());
}

#[cfg(unix)]
#[test]
fn transcode_shim_refresh_handles_present_absent_and_symlink_refusal() {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let sb = TempSandbox::new("transcode-shim-refresh");
    let cfg = ReleaseConfig::for_root(sb.path());
    let shim_path = crate::health::resolve_transcode_shim_path(&cfg);
    assert_eq!(
        shim_path,
        sb.path().join("usr/lib/aetherflow/transcode/ffmpeg"),
        "isolated config must rebase transcode shim under isolated_root"
    );

    let release_v1 = cfg.releases_dir.join("1700000100");
    fs::create_dir_all(release_v1.join("bin")).unwrap();
    fs::write(release_v1.join("bin/af-transcode"), b"transcode-v2-binary").unwrap();
    fs::set_permissions(
        release_v1.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&release_v1, &cfg.current_link).unwrap();

    // 1. Absent shim stays dormant and never creates parent directories or files.
    assert!(
        !crate::health::refresh_installed_transcode_shim(&cfg).unwrap(),
        "absent shim should remain dormant"
    );
    assert!(!shim_path.exists());
    assert!(!shim_path.parent().unwrap().exists());

    // 2. Existing regular shim is atomically replaced (new inode, 0755, no leftover temps).
    let shim_dir = shim_path.parent().unwrap();
    fs::create_dir_all(shim_dir).unwrap();
    fs::write(&shim_path, b"old-shim-v1").unwrap();
    fs::set_permissions(&shim_path, fs::Permissions::from_mode(0o755)).unwrap();
    let old_ino = fs::symlink_metadata(&shim_path).unwrap().ino();
    let mut old_open_fd = fs::File::open(&shim_path).unwrap();

    assert!(
        crate::health::refresh_installed_transcode_shim(&cfg).unwrap(),
        "existing regular shim must be refreshed"
    );
    let new_meta = fs::symlink_metadata(&shim_path).unwrap();
    assert!(new_meta.file_type().is_file());
    assert_eq!(new_meta.permissions().mode() & 0o777, 0o755);
    assert_ne!(
        new_meta.ino(),
        old_ino,
        "atomic rename must replace inode rather than truncating in place"
    );
    assert_eq!(fs::read(&shim_path).unwrap(), b"transcode-v2-binary");
    let mut old_bytes = Vec::new();
    old_open_fd.read_to_end(&mut old_bytes).unwrap();
    assert_eq!(
        old_bytes, b"old-shim-v1",
        "already-open handle to old shim inode must remain intact"
    );
    let entries: Vec<String> = fs::read_dir(shim_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["ffmpeg".to_string()],
        "no temporary sibling files may remain after rename"
    );

    // 3. Legacy release without bin/af-transcode stays dormant and preserves existing shim.
    let legacy_release = cfg.releases_dir.join("1700000101");
    fs::create_dir_all(&legacy_release).unwrap();
    fs::remove_file(&cfg.current_link).unwrap();
    std::os::unix::fs::symlink(&legacy_release, &cfg.current_link).unwrap();
    assert!(!crate::health::refresh_installed_transcode_shim(&cfg).unwrap());
    assert_eq!(fs::read(&shim_path).unwrap(), b"transcode-v2-binary");

    // Restore modern release link for symlink refusal tests.
    fs::remove_file(&cfg.current_link).unwrap();
    std::os::unix::fs::symlink(&release_v1, &cfg.current_link).unwrap();

    // 4. Symlink at shim file is refused without modifying symlink or target.
    let victim = sb.path().join("shim-victim");
    fs::write(&victim, b"UNTOUCHED-VICTIM").unwrap();
    fs::remove_file(&shim_path).unwrap();
    std::os::unix::fs::symlink(&victim, &shim_path).unwrap();
    let sym_err = crate::health::refresh_installed_transcode_shim(&cfg).unwrap_err();
    assert!(matches!(sym_err, ReleaseError::PathValidation { .. }));
    assert!(fs::symlink_metadata(&shim_path)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&victim).unwrap(), b"UNTOUCHED-VICTIM");

    // 5. Symlinked parent directory is refused without modifying outside target.
    let outside_dir = sb.path().join("outside-transcode-dir");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_ffmpeg = outside_dir.join("ffmpeg");
    fs::write(&outside_ffmpeg, b"OUTSIDE-VICTIM").unwrap();
    fs::remove_dir_all(shim_dir).unwrap();
    std::os::unix::fs::symlink(&outside_dir, shim_dir).unwrap();
    let dir_sym_err = crate::health::refresh_installed_transcode_shim(&cfg).unwrap_err();
    assert!(matches!(dir_sym_err, ReleaseError::PathValidation { .. }));
    assert_eq!(fs::read(&outside_ffmpeg).unwrap(), b"OUTSIDE-VICTIM");

    // 6. Symlinked release bin/af-transcode source is refused.
    fs::remove_file(shim_dir).unwrap();
    fs::create_dir_all(shim_dir).unwrap();
    fs::write(&shim_path, b"keep-existing-shim").unwrap();
    fs::remove_file(release_v1.join("bin/af-transcode")).unwrap();
    std::os::unix::fs::symlink(&victim, release_v1.join("bin/af-transcode")).unwrap();
    let src_sym_err = crate::health::refresh_installed_transcode_shim(&cfg).unwrap_err();
    assert!(matches!(src_sym_err, ReleaseError::PathValidation { .. }));
    assert_eq!(fs::read(&shim_path).unwrap(), b"keep-existing-shim");
}

#[cfg(unix)]
#[test]
fn transcode_worker_restarts_when_active_and_recovers_when_enabled() {
    use crate::health::WorkerRestartOutcome;
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("transcode-worker-restart");
    let log_path = sb.path().join("systemctl.log");
    let deploy_log = sb.path().join("deploy.jsonl");
    let active_flag = sb.path().join("worker-active");
    let enabled_flag = sb.path().join("worker-enabled");
    let fail_restart_flag = sb.path().join("worker-fail-restart");
    let fake_systemctl = sb.path().join("systemctl");
    fs::write(
        &fake_systemctl,
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> \"{}\"\n\
             if [ \"$1\" = \"is-active\" ]; then\n\
               [ -f \"{}\" ] && exit 0\n\
               exit 3\n\
             fi\n\
             if [ \"$1\" = \"is-enabled\" ]; then\n\
               state=disabled\n\
               [ -f \"{}\" ] && state=\"$(cat \"{}\")\"\n\
               printf '%s\\n' \"$state\"\n\
               case \"$state\" in disabled|masked|linked|linked-runtime) exit 1 ;; esac\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"restart\" ] && [ -f \"{}\" ]; then\n\
               echo \"simulated restart failure\" >&2\n\
               exit 1\n\
             fi\n\
             exit 0\n",
            log_path.display(),
            active_flag.display(),
            enabled_flag.display(),
            enabled_flag.display(),
            fail_restart_flag.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_systemctl, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Inactive + disabled worker: checks is-active and is-enabled, does NOT restart.
    let outcome_disabled = crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
        &fake_systemctl,
        Some(&deploy_log),
    )
    .unwrap();
    assert_eq!(outcome_disabled, WorkerRestartOutcome::Skipped);
    assert_eq!(
        fs::read_to_string(&log_path).unwrap(),
        "is-active --quiet af-transcode-worker.service\n\
         is-enabled af-transcode-worker.service\n"
    );

    // 1b. `is-enabled` exits 0 for static/alias/indirect/generated/transient units; never start them.
    for state in ["static", "alias", "indirect", "generated", "transient"] {
        fs::write(&log_path, "").unwrap();
        fs::write(&enabled_flag, state).unwrap();
        let outcome = crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
            &fake_systemctl,
            Some(&deploy_log),
        )
        .unwrap();
        assert_eq!(outcome, WorkerRestartOutcome::Skipped, "state {state}");
        assert_eq!(
            fs::read_to_string(&log_path).unwrap(),
            "is-active --quiet af-transcode-worker.service\n\
             is-enabled af-transcode-worker.service\n"
        );
    }

    // 2. Inactive + enabled worker (e.g. crash-looping/failed): runs reset-failed then restart.
    fs::write(&log_path, "").unwrap();
    fs::write(&enabled_flag, "enabled").unwrap();
    let outcome_recovered = crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
        &fake_systemctl,
        Some(&deploy_log),
    )
    .unwrap();
    assert_eq!(outcome_recovered, WorkerRestartOutcome::RecoveredEnabled);
    assert_eq!(
        fs::read_to_string(&log_path).unwrap(),
        "is-active --quiet af-transcode-worker.service\n\
         is-enabled af-transcode-worker.service\n\
         reset-failed af-transcode-worker.service\n\
         restart af-transcode-worker.service\n"
    );

    // 3. Inactive + enabled worker whose recovery restart fails: logs WARN and does NOT error.
    fs::write(&log_path, "").unwrap();
    fs::write(&fail_restart_flag, "1").unwrap();
    let outcome_recovery_failed =
        crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
            &fake_systemctl,
            Some(&deploy_log),
        )
        .unwrap();
    assert_eq!(
        outcome_recovery_failed,
        WorkerRestartOutcome::RecoveryFailed
    );
    assert_eq!(
        fs::read_to_string(&log_path).unwrap(),
        "is-active --quiet af-transcode-worker.service\n\
         is-enabled af-transcode-worker.service\n\
         reset-failed af-transcode-worker.service\n\
         restart af-transcode-worker.service\n"
    );
    let warn_log = fs::read_to_string(&deploy_log).unwrap();
    assert!(
        warn_log.contains("\"level\":\"WARN\"") && warn_log.contains("af-transcode-worker.service"),
        "expected WARN entry in deploy JSONL log, got: {warn_log}"
    );

    // 4. Active worker: checks is-active and restarts af-transcode-worker.service (no reset-failed).
    fs::remove_file(&fail_restart_flag).unwrap();
    fs::write(&log_path, "").unwrap();
    fs::write(&active_flag, "1").unwrap();
    let outcome_active = crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
        &fake_systemctl,
        Some(&deploy_log),
    )
    .unwrap();
    assert_eq!(outcome_active, WorkerRestartOutcome::RestartedActive);
    assert_eq!(
        fs::read_to_string(&log_path).unwrap(),
        "is-active --quiet af-transcode-worker.service\nrestart af-transcode-worker.service\n"
    );

    // 5. Active worker whose restart fails: propagates Systemd error.
    fs::write(&log_path, "").unwrap();
    fs::write(&fail_restart_flag, "1").unwrap();
    let err = crate::health::restart_transcode_worker_if_active_or_enabled_with_bin(
        &fake_systemctl,
        Some(&deploy_log),
    )
    .unwrap_err();
    assert!(matches!(err, ReleaseError::Systemd { .. }));
    assert_eq!(
        fs::read_to_string(&log_path).unwrap(),
        "is-active --quiet af-transcode-worker.service\nrestart af-transcode-worker.service\n"
    );
}

#[cfg(unix)]
#[test]
fn w1b_r2_helper_preflight_custom_cli_dir_af_heal_cleanup_and_artifact_precedence() {
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;

    let sb = TempSandbox::new("w1b-r2-parity");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    let custom_bin = sb.path().join("custom/bin");
    cfg.cli_bin_dir = custom_bin.clone();

    let rel_dir = cfg.releases_dir.join("100");
    fs::create_dir_all(rel_dir.join("packages/system")).unwrap();
    fs::write(
        rel_dir.join("packages/system/af-certbot-sync"),
        "#!/bin/sh\necho cb\n",
    )
    .unwrap();
    fs::write(
        rel_dir.join("packages/system/af-systemd-sandbox"),
        "#!/bin/sh\necho sb\n",
    )
    .unwrap();
    fs::write(
        rel_dir.join("packages/system/af-heal"),
        "#!/bin/sh\necho legacy\n",
    )
    .unwrap();
    fs::write(rel_dir.join("packages/EGM.md"), "internal\n").unwrap();
    fs::write(rel_dir.join("packages/README.md"), "readme\n").unwrap();

    // Create retired /usr/bin/af-heal to confirm sync removes it.
    let usr_bin = sb.path().join("usr/bin");
    fs::create_dir_all(&usr_bin).unwrap();
    fs::write(usr_bin.join("af-heal"), "old-heal").unwrap();

    // 1. Pre-swap preflight rejects a symlinked destination subdirectory before any sync occurs.
    let outside_dir = sb.path().join("outside-dir");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::create_dir_all(&custom_bin).unwrap();
    fs::create_dir_all(custom_bin.join("AetherFlow")).unwrap();
    symlink(&outside_dir, custom_bin.join("AetherFlow/system")).unwrap();
    let err =
        crate::engine::preflight_release_packages_and_helpers(&cfg, &rel_dir, false).unwrap_err();
    assert!(matches!(err, ReleaseError::PathValidation { .. }));
    fs::remove_file(custom_bin.join("AetherFlow/system")).unwrap();

    // 2. Legacy symlinked leaf at custom cli_bin_dir/af-certbot-sync is atomically upgraded to a
    // regular file without modifying the symlink target (matching release-manager.sh PIPE-02),
    // retired af-heal is removed, and EGM.md / README.md / system/af-heal are skipped.
    let outside = sb.path().join("outside-file");
    fs::write(&outside, "x").unwrap();
    symlink(&outside, custom_bin.join("af-certbot-sync")).unwrap();
    crate::engine::preflight_release_packages_and_helpers(&cfg, &rel_dir, false).unwrap();
    crate::engine::sync_release_packages_and_helpers(&cfg, &rel_dir, false).unwrap();

    assert!(!fs::symlink_metadata(custom_bin.join("af-certbot-sync"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(custom_bin.join("af-certbot-sync").is_file());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "x");
    assert!(custom_bin
        .join("AetherFlow/system/af-certbot-sync")
        .is_file());
    assert!(!custom_bin.join("AetherFlow/EGM.md").exists());
    assert!(!custom_bin.join("AetherFlow/README.md").exists());
    assert!(!custom_bin.join("AetherFlow/system/af-heal").exists());
    assert!(!usr_bin.join("af-heal").exists());

    // 2b. Symlinked retired /usr/bin/af-heal is unlinked cleanly without touching its target (W1B-02).
    symlink(&outside, usr_bin.join("af-heal")).unwrap();
    assert!(usr_bin.join("af-heal").symlink_metadata().is_ok());
    crate::engine::sync_release_packages_and_helpers(&cfg, &rel_dir, false).unwrap();
    assert!(usr_bin.join("af-heal").symlink_metadata().is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "x");

    // 3. ARTIFACT_NAME takes precedence over legacy RELEASE_ASSET_NAME (matching release-manager.sh).
    let mut env_map = HashMap::new();
    env_map.insert("AETHERFLOW_SKIP_ENV_FILES".to_string(), "1".to_string());
    env_map.insert("ARTIFACT_NAME".to_string(), "primary.tar.gz".to_string());
    env_map.insert(
        "RELEASE_ASSET_NAME".to_string(),
        "legacy.tar.gz".to_string(),
    );
    let loaded = ReleaseConfig::load_for_root_with_env(Some(sb.path()), None, &env_map).unwrap();
    assert_eq!(loaded.artifact_name, "primary.tar.gz");
}

#[cfg(unix)]
#[test]
fn reconcile_peer_transcode_state_migrates_legacy_setup_and_stays_dormant_on_standalone() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let sb = TempSandbox::new("reconcile-peer-transcode");
    let cfg = ReleaseConfig::for_root(sb.path());
    let release_v1 = cfg.releases_dir.join("1700000100");
    fs::create_dir_all(release_v1.join("bin")).unwrap();
    fs::write(release_v1.join("bin/af-transcode"), b"transcode-v15-bin").unwrap();
    fs::set_permissions(
        release_v1.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&release_v1, &cfg.current_link).unwrap();

    // 1. Standalone host with no shim and no managed transcode units stays completely dormant.
    let dormant = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(!dormant.any_changes());
    assert!(!dormant.jellyfin_dropin_present);
    assert!(!sb.path().join("etc/aetherflow-transcode").exists());

    // 2. Shim refresh fixes 0700 parent dirs without touching /usr/lib.
    let shim_path = crate::health::resolve_transcode_shim_path(&cfg);
    let shim_dir = shim_path.parent().unwrap();
    let af_lib_dir = shim_dir.parent().unwrap();
    let usr_lib_dir = af_lib_dir.parent().unwrap();
    fs::create_dir_all(shim_dir).unwrap();
    fs::write(&shim_path, b"old-shim").unwrap();
    fs::set_permissions(&shim_path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(usr_lib_dir, fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(af_lib_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(shim_dir, fs::Permissions::from_mode(0o700)).unwrap();

    assert!(crate::health::refresh_installed_transcode_shim(&cfg).unwrap());
    assert_eq!(
        fs::metadata(usr_lib_dir).unwrap().permissions().mode() & 0o777,
        0o750,
        "refresh must never modify /usr/lib permissions"
    );
    assert_eq!(
        fs::metadata(af_lib_dir).unwrap().permissions().mode() & 0o011,
        0o011
    );
    assert_eq!(
        fs::metadata(shim_dir).unwrap().permissions().mode() & 0o011,
        0o011
    );

    // 3. Legacy controller + worker artifacts are migrated and reconciled atomically.
    let legacy_env = sb.path().join("etc/aetherflow/transcode.env");
    fs::create_dir_all(legacy_env.parent().unwrap()).unwrap();
    let custom_env = "# Custom operator tuning\nAF_TRANSCODE_WORKER_MAX_JOBS=6\n";
    fs::write(&legacy_env, custom_env).unwrap();

    let header = af_models::peer_managed::PEER_MANAGED_HEADER;
    let jf_dir = cfg.systemd_units_dst.join("jellyfin.service.d");
    fs::create_dir_all(&jf_dir).unwrap();
    let jf_conf = jf_dir.join("20-aetherflow-transcode.conf");
    fs::write(
        &jf_conf,
        format!(
            "{header}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n\
             Environment=JELLYFIN_FFMPEG=/usr/lib/aetherflow/transcode/ffmpeg\n\
             Environment=TMPDIR=/var/cache/jellyfin/af-tmp\n"
        ),
    )
    .unwrap();

    let worker_unit = cfg.systemd_units_dst.join("af-transcode-worker.service");
    fs::write(
        &worker_unit,
        format!(
            "{header}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n\
             ExecStart=/opt/AetherFlow/releases/old-epoch/bin/af-transcode worker\n"
        ),
    )
    .unwrap();

    let api_conf = cfg
        .systemd_units_dst
        .join("aetherflow-api.service.d/20-aetherflow-transcode.conf");
    fs::create_dir_all(api_conf.parent().unwrap()).unwrap();
    fs::write(
        &api_conf,
        format!("{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"),
    )
    .unwrap();

    let runner_conf = cfg
        .systemd_units_dst
        .join("aetherflow-runner.service.d/20-aetherflow-transcode.conf");
    fs::create_dir_all(runner_conf.parent().unwrap()).unwrap();
    fs::write(
        &runner_conf,
        format!("{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"),
    )
    .unwrap();

    // Reset shim dirs to 0700 again to verify reconcile_peer_transcode_state also heals them.
    fs::set_permissions(af_lib_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let rep = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(rep.shim_dirs_changed);
    assert!(rep.transcode_env_migrated);
    assert!(rep.jellyfin_dropin_present);
    assert!(rep.jellyfin_dropin_changed);
    assert!(rep.worker_unit_changed);
    assert!(rep.api_dropin_changed);
    assert!(rep.runner_dropin_changed);

    let new_env = sb.path().join("etc/aetherflow-transcode/transcode.env");
    assert_eq!(fs::read_to_string(&new_env).unwrap(), custom_env);
    assert_eq!(fs::read_to_string(&legacy_env).unwrap(), custom_env);
    assert_eq!(
        fs::metadata(&new_env).unwrap().permissions().mode() & 0o777,
        0o640
    );

    let jf_env = jf_dir.join("20-aetherflow-transcode.env");
    let jf_env_text = fs::read_to_string(&jf_env).unwrap();
    assert!(jf_env_text.starts_with(header));
    assert!(
        jf_env_text.contains("JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg\n")
    );
    let jf_conf_text = fs::read_to_string(&jf_conf).unwrap();
    assert!(jf_conf_text.contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));
    assert!(jf_conf_text.contains("20-aetherflow-transcode.env\n"));

    let worker_text = fs::read_to_string(&worker_unit).unwrap();
    assert!(worker_text.contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));
    assert!(worker_text.contains("ExecStart=/opt/AetherFlow/current/bin/af-transcode worker\n"));
    assert!(worker_text.contains("Group=af-transcode\n"));
    assert!(worker_text.contains("SupplementaryGroups=render video af-transcode jellyfin\n"));
    assert!(worker_text.contains("PrivateNetwork=yes\n"));
    assert!(worker_text.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(worker_text.contains(
        "ReadWritePaths=-/run/aetherflow-transcode-worker -/var/cache/jellyfin -/var/cache/silo\n"
    ));
    let api_text = fs::read_to_string(&api_conf).unwrap();
    assert!(api_text.contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));
    assert!(api_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(!api_text.contains("SupplementaryGroups=jellyfin"));
    assert!(jf_conf_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(fs::read_to_string(&runner_conf)
        .unwrap()
        .contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));

    // Second pass is completely idempotent.
    let rep2 = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(!rep2.any_changes());
    assert!(rep2.jellyfin_dropin_present);
    assert_eq!(
        rep2.enabled_apps,
        vec![af_models::transcode_apps::TranscodeAppId::Jellyfin]
    );

    // 4. Unmanaged file without managed header is left untouched.
    let custom_jf_conf = "[Service]\nEnvironment=CUSTOM_ONLY=1\n";
    fs::write(&jf_conf, custom_jf_conf).unwrap();
    let rep_unmanaged = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(!rep_unmanaged.jellyfin_dropin_changed);
    assert_eq!(fs::read_to_string(&jf_conf).unwrap(), custom_jf_conf);

    // 5. Symlinked drop-in / env file fails closed without modifying target.
    let victim = sb.path().join("reconcile-victim");
    fs::write(&victim, "UNTOUCHED").unwrap();
    fs::remove_file(&jf_conf).unwrap();
    symlink(&victim, &jf_conf).unwrap();
    let sym_err = crate::health::reconcile_peer_transcode_state(&cfg).unwrap_err();
    assert!(matches!(sym_err, ReleaseError::PathValidation { .. }));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "UNTOUCHED");

    fs::remove_file(&jf_conf).unwrap();
    fs::remove_file(&new_env).unwrap();
    symlink(&victim, &new_env).unwrap();
    let env_sym_err = crate::health::reconcile_peer_transcode_state(&cfg).unwrap_err();
    assert!(matches!(env_sym_err, ReleaseError::PathValidation { .. }));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "UNTOUCHED");
}

#[cfg(unix)]
#[test]
fn reconcile_peer_transcode_state_supports_silo_and_af_transcode_worker_and_dispatcher_dir() {
    use af_models::transcode_apps::TranscodeAppId;
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("reconcile-silo-multiapp");
    let cfg = ReleaseConfig::for_root(sb.path());
    let release_v1 = cfg.releases_dir.join("1700000200");
    fs::create_dir_all(release_v1.join("bin")).unwrap();
    fs::write(release_v1.join("bin/af-transcode"), b"transcode-v27-bin").unwrap();
    fs::set_permissions(
        release_v1.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&release_v1, &cfg.current_link).unwrap();

    let header = af_models::peer_managed::PEER_MANAGED_HEADER;
    // Managed Silo drop-in (no Jellyfin installed on this host).
    let silo_dir = cfg.systemd_units_dst.join("af-silo.service.d");
    fs::create_dir_all(&silo_dir).unwrap();
    let silo_conf = silo_dir.join("20-aetherflow-transcode.conf");
    fs::write(
        &silo_conf,
        format!("{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"),
    )
    .unwrap();

    // Silo-only worker unit running as fallback `af-transcode` user.
    let worker_unit = cfg.systemd_units_dst.join("af-transcode-worker.service");
    fs::write(
        &worker_unit,
        format!(
            "{header}\n[Service]\nUser=af-transcode\nGroup=af-transcode\nExecStart=/opt/AetherFlow/releases/old/bin/af-transcode worker\n"
        ),
    )
    .unwrap();

    let tmpfiles_dir = sb.path().join("etc/tmpfiles.d");
    fs::create_dir_all(&tmpfiles_dir).unwrap();
    let dispatcher_tf = tmpfiles_dir.join("aetherflow-transcode.conf");
    fs::write(
        &dispatcher_tf,
        format!("{header}\nd /run/aetherflow-transcode 0750 aetherflow jellyfin -\n"),
    )
    .unwrap();

    // Existing /run/aetherflow-transcode with loose mode 0755 must be tightened to 0750.
    let runtime_dir = sb.path().join("run/aetherflow-transcode");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o755)).unwrap();

    let rep = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(rep.transcode_env_migrated);
    assert!(rep.dispatcher_runtime_dir_fixed);
    assert!(rep.tmpfiles_changed);
    assert!(!rep.jellyfin_dropin_present);
    assert!(!rep.jellyfin_dropin_changed);
    assert_eq!(rep.enabled_apps, vec![TranscodeAppId::Silo]);
    assert_eq!(rep.changed_apps, vec![TranscodeAppId::Silo]);
    assert!(rep.worker_unit_changed);

    assert_eq!(
        fs::metadata(&runtime_dir).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        fs::read_to_string(&dispatcher_tf).unwrap(),
        format!("{header}\nd /run/aetherflow-transcode 0750 aetherflow af-transcode -\n")
    );
    let silo_tf = tmpfiles_dir.join("aetherflow-transcode-silo.conf");
    assert_eq!(
        fs::read_to_string(&silo_tf).unwrap(),
        format!("{header}\nd /var/cache/silo/af-tmp 0750 silo silo -\n")
    );

    let silo_env = silo_dir.join("20-aetherflow-transcode.env");
    let silo_env_text = fs::read_to_string(&silo_env).unwrap();
    assert!(silo_env_text.starts_with(header));
    assert!(silo_env_text.contains("SILO_FFMPEG_PATH=/usr/lib/aetherflow/transcode/ffmpeg\n"));
    assert!(silo_env_text.contains("TMPDIR=/var/cache/silo/af-tmp\n"));

    let silo_conf_text = fs::read_to_string(&silo_conf).unwrap();
    assert!(silo_conf_text.contains("SupplementaryGroups=af-transcode\n"));
    assert!(silo_conf_text
        .contains("ReadWritePaths=-/run/aetherflow-transcode -/var/cache/silo/af-tmp\n"));
    assert!(silo_conf_text.contains("EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"));
    assert!(silo_conf_text.contains("20-aetherflow-transcode.env\n"));

    let worker_text = fs::read_to_string(&worker_unit).unwrap();
    assert!(worker_text.contains("User=af-transcode\n"));
    assert!(worker_text.contains("Group=af-transcode\n"));
    assert!(worker_text.contains("SupplementaryGroups=render video af-transcode\n"));
    assert!(worker_text.contains("PrivateNetwork=yes\n"));
    assert!(worker_text.contains("RestrictAddressFamilies=AF_UNIX\n"));
    assert!(!worker_text.contains("SupplementaryGroups=render video af-transcode jellyfin"));

    // Idempotent on second pass.
    let rep2 = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(!rep2.any_changes());
    assert_eq!(rep2.enabled_apps, vec![TranscodeAppId::Silo]);
    assert!(rep2.changed_apps.is_empty());
}

#[cfg(unix)]
#[test]
fn reconcile_peer_transcode_state_normalises_legacy_header_to_canonical_and_preserves_unmanaged() {
    use af_models::peer_managed::{LEGACY_PEER_TRANSCODE_MANAGED_HEADER, PEER_MANAGED_HEADER};
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("reconcile-legacy-header");
    let cfg = ReleaseConfig::for_root(sb.path());
    let release_v1 = cfg.releases_dir.join("1700000300");
    fs::create_dir_all(release_v1.join("bin")).unwrap();
    fs::write(release_v1.join("bin/af-transcode"), b"transcode-legacy-bin").unwrap();
    fs::set_permissions(
        release_v1.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&release_v1, &cfg.current_link).unwrap();

    // Runner drop-in and dispatcher tmpfiles already have up-to-date bodies, differing ONLY in the
    // legacy v4.0.7-v4.1.0 header — both must still be rewritten with the canonical header.
    let runner_conf = cfg
        .systemd_units_dst
        .join("aetherflow-runner.service.d/20-aetherflow-transcode.conf");
    fs::create_dir_all(runner_conf.parent().unwrap()).unwrap();
    fs::write(
        &runner_conf,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow-transcode/transcode.env\n"
        ),
    )
    .unwrap();

    let tmpfiles_dir = sb.path().join("etc/tmpfiles.d");
    fs::create_dir_all(&tmpfiles_dir).unwrap();
    let dispatcher_tf = tmpfiles_dir.join("aetherflow-transcode.conf");
    fs::write(
        &dispatcher_tf,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             d /run/aetherflow-transcode 0750 aetherflow af-transcode -\n"
        ),
    )
    .unwrap();

    // Jellyfin drop-in + env and worker + API drop-in carrying the legacy header.
    let jf_dir = cfg.systemd_units_dst.join("jellyfin.service.d");
    fs::create_dir_all(&jf_dir).unwrap();
    let jf_conf = jf_dir.join("20-aetherflow-transcode.conf");
    let jf_env = jf_dir.join("20-aetherflow-transcode.env");
    fs::write(
        &jf_conf,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n"
        ),
    )
    .unwrap();
    fs::write(
        &jf_env,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             # Replaces the stock --ffmpeg option from /etc/default/jellyfin with the AetherFlow shim.\n\
             JELLYFIN_FFMPEG_OPT=--ffmpeg=/usr/lib/aetherflow/transcode/ffmpeg\n"
        ),
    )
    .unwrap();

    let worker_unit = cfg.systemd_units_dst.join("af-transcode-worker.service");
    fs::write(
        &worker_unit,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             [Service]\n\
             ExecStart=/opt/AetherFlow/releases/1796015089/bin/af-transcode worker\n"
        ),
    )
    .unwrap();

    let api_conf = cfg
        .systemd_units_dst
        .join("aetherflow-api.service.d/20-aetherflow-transcode.conf");
    fs::create_dir_all(api_conf.parent().unwrap()).unwrap();
    fs::write(
        &api_conf,
        format!(
            "{LEGACY_PEER_TRANSCODE_MANAGED_HEADER}\n\
             [Service]\n\
             EnvironmentFile=-/etc/aetherflow/transcode.env\n"
        ),
    )
    .unwrap();

    // Unmanaged operator-owned Silo drop-in (no managed header) must remain untouched.
    let silo_dir = cfg.systemd_units_dst.join("af-silo.service.d");
    fs::create_dir_all(&silo_dir).unwrap();
    let silo_conf = silo_dir.join("20-aetherflow-transcode.conf");
    let operator_silo_conf = "[Service]\nEnvironment=OPERATOR_CUSTOM=1\n";
    fs::write(&silo_conf, operator_silo_conf).unwrap();

    let rep = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(rep.runner_dropin_changed);
    assert!(rep.tmpfiles_changed);
    assert!(rep.jellyfin_dropin_changed);
    assert!(rep.worker_unit_changed);
    assert!(rep.api_dropin_changed);
    assert_eq!(
        rep.enabled_apps,
        vec![af_models::transcode_apps::TranscodeAppId::Jellyfin]
    );

    for path in [
        &runner_conf,
        &dispatcher_tf,
        &jf_conf,
        &jf_env,
        &worker_unit,
        &api_conf,
    ] {
        let text = fs::read_to_string(path).unwrap();
        assert!(
            text.starts_with(PEER_MANAGED_HEADER),
            "{} should be normalised to canonical header, got:\n{text}",
            path.display()
        );
        assert!(
            !text.contains(LEGACY_PEER_TRANSCODE_MANAGED_HEADER),
            "{} must not retain legacy header",
            path.display()
        );
    }

    assert_eq!(
        fs::read_to_string(&silo_conf).unwrap(),
        operator_silo_conf,
        "unmanaged file without header must remain untouched"
    );

    let rep2 = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(!rep2.any_changes());
}

#[cfg(unix)]
#[test]
fn restart_enabled_transcode_apps_if_idle_respects_active_ffmpeg_in_cgroup_and_proc() {
    use af_models::transcode_apps::TranscodeAppId;
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("restart-apps-if-idle");
    let proc_dir = sb.path().join("proc");
    let cgroup_root = sb.path().join("cgroup");
    let log_file = sb.path().join("release.jsonl");
    let cmd_log = sb.path().join("systemctl.log");

    // Jellyfin (PID 100): active & idle (no ffmpeg in cgroup).
    let jf_cg = cgroup_root.join("system.slice/jellyfin.service");
    fs::create_dir_all(&jf_cg).unwrap();
    fs::write(jf_cg.join("cgroup.procs"), "100\n").unwrap();
    fs::create_dir_all(proc_dir.join("100")).unwrap();
    fs::write(proc_dir.join("100/comm"), "jellyfin\n").unwrap();

    // Silo (PID 200): active & BUSY (child PID 201 running ffmpeg in cgroup).
    let silo_cg = cgroup_root.join("system.slice/af-silo.service");
    fs::create_dir_all(&silo_cg).unwrap();
    fs::write(silo_cg.join("cgroup.procs"), "200\n201\n").unwrap();
    fs::create_dir_all(proc_dir.join("200")).unwrap();
    fs::write(proc_dir.join("200/comm"), "silo\n").unwrap();
    fs::create_dir_all(proc_dir.join("201")).unwrap();
    fs::write(proc_dir.join("201/comm"), "ffmpeg\n").unwrap();
    fs::write(
        proc_dir.join("201/cmdline"),
        b"/usr/lib/aetherflow/transcode/ffmpeg\0-i\0movie.mkv\0",
    )
    .unwrap();

    let fake_systemctl = sb.path().join("systemctl");
    fs::write(
        &fake_systemctl,
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> \"{}\"\n\
             case \"$1\" in\n\
               is-active) exit 0 ;;\n\
               show)\n\
                 case \"$2:$4\" in\n\
                   --property=MainPID:jellyfin.service) echo 100 ;;\n\
                   --property=MainPID:af-silo.service) echo 200 ;;\n\
                   --property=ControlGroup:jellyfin.service) echo /system.slice/jellyfin.service ;;\n\
                   --property=ControlGroup:af-silo.service) echo /system.slice/af-silo.service ;;\n\
                 esac\n\
                 exit 0 ;;\n\
               restart) exit 0 ;;\n\
             esac\n\
             exit 0\n",
            cmd_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_systemctl, fs::Permissions::from_mode(0o755)).unwrap();

    let restarted = crate::health::restart_enabled_transcode_apps_if_idle_with_bin(
        &fake_systemctl,
        &proc_dir,
        &cgroup_root,
        &[TranscodeAppId::Jellyfin, TranscodeAppId::Silo],
        &log_file,
    );
    assert_eq!(restarted, vec![TranscodeAppId::Jellyfin]);
    let cmds = fs::read_to_string(&cmd_log).unwrap();
    assert!(cmds.contains("restart jellyfin.service\n"));
    assert!(!cmds.contains("restart af-silo.service\n"));

    // Once Silo's ffmpeg child exits, Silo is restarted too.
    fs::write(silo_cg.join("cgroup.procs"), "200\n").unwrap();
    fs::write(&cmd_log, "").unwrap();
    let restarted2 = crate::health::restart_enabled_transcode_apps_if_idle_with_bin(
        &fake_systemctl,
        &proc_dir,
        &cgroup_root,
        &[TranscodeAppId::Silo],
        &log_file,
    );
    assert_eq!(restarted2, vec![TranscodeAppId::Silo]);
    assert!(fs::read_to_string(&cmd_log)
        .unwrap()
        .contains("restart af-silo.service\n"));
}

#[cfg(unix)]
#[test]
fn stage3_deploy_hands_off_peer_transcode_reconcile_to_target_release_binary_after_swap() {
    use af_models::transcode_apps::TranscodeAppId;
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage3-handoff-deploy");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.health_retries = 2;
    cfg.health_interval = std::time::Duration::from_millis(0);
    cfg.skip_provenance_verify = true;

    // Seed an outgoing release v1 whose `bin/af` must NOT be invoked during Stage 3.
    let v1_dir = cfg.releases_dir.join("1700000001");
    fs::create_dir_all(v1_dir.join("bin")).unwrap();
    let v1_af = v1_dir.join("bin/af");
    fs::write(
        &v1_af,
        "#!/bin/sh\necho 'OUTGOING_V1_CALLED' >&2\nexit 99\n",
    )
    .unwrap();
    fs::set_permissions(&v1_af, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(v1_dir.join("aetherflow-api"), b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(
        v1_dir.join("aetherflow-api"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(v1_dir.join(".version"), b"v4.1.0\n").unwrap();
    std::os::unix::fs::symlink(&v1_dir, &cfg.current_link).unwrap();

    // Seed a database so Stage 1.5 snapshot succeeds.
    seed_valid_sqlite_db(&cfg.data_dir.join(&cfg.sqlite_db), "v1-data");

    // Candidate release v2 ships a target `bin/af` that records argv/env/current_link
    // and emits a valid CliResponseEnvelope including a future unknown app ID to verify
    // forward-compatible parsing.
    let capture_file = sb.path().join("handoff-capture.txt");
    let v2_af_script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         CUR_TARGET=$(readlink \"$CURRENT_LINK\")\n\
         printf 'SELF=%s\\nARGS=%s\\nCUR=%s\\nROOT=%s\\nHANDOFF=%s\\nUNITS=%s\\n' \\\n\
           \"$0\" \"$*\" \"$CUR_TARGET\" \"${{AETHERFLOW_RELEASE_ROOT:-}}\" \\\n\
           \"${{AETHERFLOW_STAGE3_RECONCILE_HANDOFF:-}}\" \"${{SYSTEMD_UNITS_DST:-}}\" \\\n\
           > \"{capture}\"\n\
         printf '{{\"status\":\"ok\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":0,\"message\":\"ok\",\"data\":{{\"shim_dirs_changed\":false,\"transcode_env_migrated\":false,\"transcode_env_mode_fixed\":false,\"dispatcher_runtime_dir_fixed\":false,\"tmpfiles_changed\":false,\"jellyfin_dropin_present\":true,\"jellyfin_dropin_changed\":true,\"enabled_apps\":[\"jellyfin\",\"future_app\"],\"changed_apps\":[\"jellyfin\",\"future_app\"],\"worker_unit_changed\":true,\"api_dropin_changed\":false,\"runner_dropin_changed\":false}}}}\\n'\n",
        capture = capture_file.display()
    );

    let archive_src = sb.path().join("v2-release.tar.gz");
    let (archive_path, manifest) = build_synthetic_release_tarball(
        &archive_src,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"#!/bin/sh\nexit 0\n", EntryType::Regular),
            ("bin/af", v2_af_script.as_bytes(), EntryType::Regular),
            (".version", b"v4.2.0\n", EntryType::Regular),
            (
                "web/dist/index.html",
                b"<html>v2</html>",
                EntryType::Regular,
            ),
            ("web/dist/app.wasm", b"\0asm\x01\0\0\0", EntryType::Regular),
        ],
    );

    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.2.0".to_string()),
        archive_source: archive_path,
        manifest_content: manifest,
    };
    let prober = MockHealthProber::new(vec![Ok(HealthCheckAttempt {
        http_status: 200,
        body: r#"{"status":"ready"}"#.to_string(),
    })]);
    let engine = ReleaseEngine::new(
        cfg.clone(),
        provider,
        NoopLifecycleController::default(),
        prober,
    );

    let outcome = engine
        .execute(&ReleaseOptions {
            command: ReleaseCommand::Deploy,
            channel: ReleaseChannel::Stable,
            dry_run: false,
            offline: false,
            from_source: false,
        })
        .expect("deploy with Stage 3 target-release handoff should succeed");

    let deploy_rep = match outcome {
        ReleaseOutcome::Deploy(rep) => rep,
        other => panic!("expected Deploy outcome, got {other:?}"),
    };

    let capture = fs::read_to_string(&capture_file).expect("target bin/af should have executed");
    assert!(
        capture.contains(&format!(
            "SELF={}\n",
            deploy_rep.release_dir.join("bin/af").display()
        )),
        "expected new candidate bin/af to run, got:\n{capture}"
    );
    assert!(
        capture.contains(&format!(
            "ARGS=--json --root {} release reconcile-transcode\n",
            sb.path().display()
        )),
        "unexpected args passed to target bin/af:\n{capture}"
    );
    assert!(
        capture.contains(&format!("CUR={}\n", deploy_rep.release_dir.display())),
        "current_link must already point to candidate release before handoff:\n{capture}"
    );
    assert!(capture.contains(&format!("ROOT={}\n", sb.path().display())));
    assert!(capture.contains("HANDOFF=1\n"));
    assert!(capture.contains(&format!("UNITS={}\n", cfg.systemd_units_dst.display())));

    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(
        log_text
            .contains("Delegated post-swap peer transcode reconciliation to target release binary"),
        "expected handoff log entry in deploy.log:\n{log_text}"
    );

    // Direct call also parses the report with forward-compatible filtering of unknown future apps.
    let direct_rep =
        crate::health::reconcile_peer_transcode_state_for_active_release(&cfg).unwrap();
    assert!(direct_rep.jellyfin_dropin_present);
    assert!(direct_rep.jellyfin_dropin_changed);
    assert!(direct_rep.worker_unit_changed);
    assert_eq!(direct_rep.enabled_apps, vec![TranscodeAppId::Jellyfin]);
    assert_eq!(direct_rep.changed_apps, vec![TranscodeAppId::Jellyfin]);
    assert_eq!(
        direct_rep.apps_needing_idle_restart(),
        vec![TranscodeAppId::Jellyfin]
    );
}

#[cfg(unix)]
#[test]
fn stage3_reconcile_handoff_falls_back_cleanly_on_unsupported_older_binary_enoexec_and_missing() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage3-handoff-fallback");
    let cfg = ReleaseConfig::for_root(sb.path());
    let old_release = cfg.releases_dir.join("1700000100");
    fs::create_dir_all(old_release.join("bin")).unwrap();
    fs::write(old_release.join("bin/af-transcode"), b"transcode-bin").unwrap();
    fs::set_permissions(
        old_release.join("bin/af-transcode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(&old_release, &cfg.current_link).unwrap();

    // Seed legacy transcode.env and managed Jellyfin drop-in.
    let legacy_env = sb.path().join("etc/aetherflow/transcode.env");
    fs::create_dir_all(legacy_env.parent().unwrap()).unwrap();
    let custom_env = "AF_TRANSCODE_WORKER_MAX_JOBS=5\n";
    fs::write(&legacy_env, custom_env).unwrap();

    let header = af_models::peer_managed::PEER_MANAGED_HEADER;
    let jf_dir = cfg.systemd_units_dst.join("jellyfin.service.d");
    fs::create_dir_all(&jf_dir).unwrap();
    let jf_conf = jf_dir.join("20-aetherflow-transcode.conf");
    fs::write(
        &jf_conf,
        format!("{header}\n[Service]\nEnvironmentFile=-/etc/aetherflow/transcode.env\n"),
    )
    .unwrap();

    // 1. Older target binary exits 2 with `unknown release subcommand "reconcile-transcode"`.
    let older_af = old_release.join("bin/af");
    fs::write(
        &older_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"cli\",\"action\":\"parse\",\"exit_code\":2,\"error_kind\":\"usage_or_validation_error\",\"message\":\"usage error: unknown release subcommand \\\"reconcile-transcode\\\" (expected: status, deploy, rollback, cleanup, migrate-systemd)\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&older_af, fs::Permissions::from_mode(0o755)).unwrap();

    let rep = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("older binary without subcommand must fall back to in-process reconciler");
    assert!(rep.transcode_env_migrated);
    assert!(rep.jellyfin_dropin_changed);

    let new_env = sb.path().join("etc/aetherflow-transcode/transcode.env");
    assert_eq!(fs::read_to_string(&new_env).unwrap(), custom_env);
    // Legacy file is intentionally preserved for rollback safety.
    assert_eq!(fs::read_to_string(&legacy_env).unwrap(), custom_env);
    assert!(jf_dir.join("20-aetherflow-transcode.env").is_file());
    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(
        log_text.contains("does not support 'release reconcile-transcode'"),
        "expected unsupported-subcommand fallback log:\n{log_text}"
    );

    // 2. Synthetic non-ELF placeholder binary (ENOEXEC) falls back cleanly.
    fs::write(&older_af, b"placeholder-not-elf").unwrap();
    fs::set_permissions(&older_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep_enoexec = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("ENOEXEC placeholder must fall back cleanly");
    assert!(!rep_enoexec.any_changes());
    let log_text2 = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(
        log_text2.contains("ENOEXEC"),
        "expected ENOEXEC fallback log:\n{log_text2}"
    );

    // 3. Missing target `af` binary falls back cleanly.
    fs::remove_file(&older_af).unwrap();
    let rep_missing = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("missing target af binary must fall back cleanly");
    assert!(!rep_missing.any_changes());
    let log_text3 = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(
        log_text3.contains("Target release CLI binary not found"),
        "expected missing-binary fallback log:\n{log_text3}"
    );
}

#[cfg(unix)]
#[test]
fn stage3_reconcile_handoff_fails_closed_on_symlink_real_error_and_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage3-handoff-fail-closed");
    let cfg = ReleaseConfig::for_root(sb.path());
    let rel_dir = cfg.releases_dir.join("1700000200");
    fs::create_dir_all(rel_dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(&rel_dir, &cfg.current_link).unwrap();

    // 1. Symlinked target `bin/af` fails closed with PathValidation (never executed or bypassed).
    let outside_bin = sb.path().join("outside-af");
    let marker = sb.path().join("should-not-exist");
    fs::write(
        &outside_bin,
        format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&outside_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let target_af = rel_dir.join("bin/af");
    std::os::unix::fs::symlink(&outside_bin, &target_af).unwrap();

    let sym_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err("symlinked target bin/af must fail closed");
    assert!(matches!(sym_err, ReleaseError::PathValidation { .. }));
    assert!(!marker.exists(), "symlinked bin/af must never execute");

    // 2. Real reconciliation error returned by target `bin/af` propagates (no silent fallback).
    fs::remove_file(&target_af).unwrap();
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":2,\"error_kind\":\"usage_or_validation_error\",\"message\":\"refusing symlinked managed transcode file\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();

    let real_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err("real target reconciler failure must propagate");
    assert!(
        real_err
            .to_string()
            .contains("refusing symlinked managed transcode file"),
        "unexpected error: {real_err}"
    );

    // 3. Hung target `bin/af` is terminated by the process-group timeout and fails closed.
    fs::write(&target_af, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();

    let timeout_err =
        crate::health::reconcile_peer_transcode_state_for_active_release_with_timeout(
            &cfg,
            std::time::Duration::from_millis(250),
        )
        .expect_err("hung target bin/af must time out and fail closed");
    assert!(
        timeout_err
            .to_string()
            .to_ascii_lowercase()
            .contains("timed out"),
        "expected timeout error, got: {timeout_err}"
    );
}

#[cfg(unix)]
#[test]
fn stage4_rollback_attempts_previous_release_binary_and_falls_back_cleanly() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage4-rollback-handoff");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.health_retries = 2;
    cfg.health_interval = std::time::Duration::from_millis(0);

    let prev_dir = cfg.releases_dir.join("1700000010");
    let cur_dir = cfg.releases_dir.join("1700000020");
    fs::create_dir_all(prev_dir.join("bin")).unwrap();
    fs::create_dir_all(cur_dir.join("bin")).unwrap();
    fs::write(prev_dir.join("aetherflow-api"), b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(
        prev_dir.join("aetherflow-api"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let prev_called_marker = sb.path().join("prev-af-called");
    fs::write(
        prev_dir.join("bin/af"),
        format!(
            "#!/bin/sh\n\
             touch \"{}\"\n\
             printf '%s\\n' '{{\"status\":\"error\",\"domain\":\"cli\",\"action\":\"parse\",\"exit_code\":2,\"error_kind\":\"usage_or_validation_error\",\"message\":\"usage error: unknown release subcommand \\\"reconcile-transcode\\\" (expected: status, deploy, rollback, cleanup, migrate-systemd)\"}}' >&2\n\
             exit 2\n",
            prev_called_marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(prev_dir.join("bin/af"), fs::Permissions::from_mode(0o755)).unwrap();

    std::os::unix::fs::symlink(&cur_dir, &cfg.current_link).unwrap();
    write_previous_release(&cfg.releases_dir, &prev_dir).unwrap();
    seed_valid_sqlite_db(&cfg.data_dir.join(&cfg.sqlite_db), "healthy-db");

    let provider = MockArtifactProvider {
        resolved_tag: Ok("v4.1.0".to_string()),
        archive_source: sb.path().join("unused.tar.gz"),
        manifest_content: String::new(),
    };
    let prober = MockHealthProber::new(vec![Ok(HealthCheckAttempt {
        http_status: 200,
        body: r#"{"status":"ready"}"#.to_string(),
    })]);
    let engine = ReleaseEngine::new(
        cfg.clone(),
        provider,
        NoopLifecycleController::default(),
        prober,
    );

    let outcome = engine
        .execute(&ReleaseOptions {
            command: ReleaseCommand::Rollback,
            channel: ReleaseChannel::Stable,
            dry_run: false,
            offline: false,
            from_source: false,
        })
        .expect("rollback with older target binary fallback must succeed");

    match outcome {
        ReleaseOutcome::Rollback(rep) => assert_eq!(rep.reverted_to, prev_dir),
        other => panic!("expected Rollback outcome, got {other:?}"),
    }
    assert!(
        prev_called_marker.is_file(),
        "rollback Stage 4 must invoke the reverted previous release's bin/af"
    );
    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(log_text.contains("does not support 'release reconcile-transcode'"));
}

#[cfg(unix)]
#[test]
fn stage3_reconcile_handoff_rejects_option_errors_non_parse_json_and_honors_explicit_restart_list()
{
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage3-handoff-strict-classify");
    let cfg = ReleaseConfig::for_root(sb.path());
    let rel_dir = cfg.releases_dir.join("1700000300");
    fs::create_dir_all(rel_dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(&rel_dir, &cfg.current_link).unwrap();
    let target_af = rel_dir.join("bin/af");

    // 1. A target binary that supports `reconcile-transcode` but rejects an option
    // (`unknown option for 'af release reconcile-transcode': --bogus`) MUST fail closed
    // instead of silently falling back as an unsupported subcommand.
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"cli\",\"action\":\"parse\",\"exit_code\":2,\"error_kind\":\"usage_or_validation_error\",\"message\":\"unknown option for \\x27af release reconcile-transcode\\x27: --bogus\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let opt_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err("unknown option parse error must fail closed, not fall back");
    assert!(
        opt_err.to_string().contains("--bogus"),
        "expected option error detail, got: {opt_err}"
    );

    // 2. A structured JSON error with domain != "cli" or action != "parse" must NOT fall through
    // to plain-text heuristics even if its message contains legacy subcommand phrases.
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"system\",\"action\":\"exec\",\"exit_code\":2,\"message\":\"unknown release subcommand \\\"reconcile-transcode\\\"\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let non_parse_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err(
            "structured non-parse JSON error must never fall through to plain-text heuristics",
        );
    assert!(non_parse_err.to_string().contains("exit"));

    // 3. Explicit `apps_needing_idle_restart` from a newer reconciler is preferred over
    // legacy boolean-derived restart lists, while non-array types fail closed.
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"ok\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":0,\"message\":\"ok\",\"data\":{\"enabled_apps\":[\"jellyfin\"],\"changed_apps\":[],\"apps_needing_idle_restart\":[\"silo\",\"future-app\",\"silo\"]}}'\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("explicit apps_needing_idle_restart must parse forward-compatibly");
    assert_eq!(
        rep.apps_needing_idle_restart(),
        vec![af_models::transcode_apps::TranscodeAppId::Silo]
    );

    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"ok\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":0,\"message\":\"ok\",\"data\":{\"enabled_apps\":\"jellyfin\"}}'\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let bad_type_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err("non-array enabled_apps must fail closed");
    assert!(
        bad_type_err.to_string().contains("must be a JSON array"),
        "unexpected error: {bad_type_err}"
    );
}

#[cfg(unix)]
#[test]
fn stage4_rollback_falls_back_on_timeout_or_untrusted_binary_without_executing_symlink() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage4-rollback-resilient");
    let cfg = ReleaseConfig::for_root(sb.path());
    let rel_dir = cfg.releases_dir.join("1700000400");
    fs::create_dir_all(rel_dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(&rel_dir, &cfg.current_link).unwrap();
    let target_af = rel_dir.join("bin/af");

    // 1. Hung rollback target binary times out -> logs ERROR and falls back to in-process
    // reconciliation instead of aborting Stage 4 rollback before restarting services.
    fs::write(&target_af, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep_timeout = crate::health::reconcile_peer_transcode_state_for_rollback_with_timeout(
        &cfg,
        std::time::Duration::from_millis(200),
    )
    .expect("rollback handoff timeout must fall back to in-process reconciler");
    assert!(!rep_timeout.any_changes());

    // 2. Symlinked rollback target binary is NEVER executed; logs ERROR and falls back.
    fs::remove_file(&target_af).unwrap();
    let outside = sb.path().join("outside-rollback-af");
    let marker = sb.path().join("rollback-symlink-must-not-run");
    fs::write(
        &outside,
        format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&outside, &target_af).unwrap();

    let rep_sym = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect("rollback handoff trust error must skip untrusted binary and fall back");
    assert!(!rep_sym.any_changes());
    assert!(
        !marker.exists(),
        "untrusted symlinked binary must never execute even during rollback fallback"
    );

    // 3. Real reconciliation error (`domain == "release"`, `action == "reconcile-transcode"`)
    // still propagates on rollback.
    fs::remove_file(&target_af).unwrap();
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":2,\"message\":\"real rollback reconcile error\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let real_err = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect_err("real domain=release error must still propagate on rollback");
    assert!(real_err
        .to_string()
        .contains("real rollback reconcile error"));

    // 4. Signal-killed target binary (`SIGKILL`), non-JSON crash (`exit 101`), and `cli/parse`
    // option-mismatch errors all log ERROR and fall back to in-process reconciliation on rollback
    // instead of aborting Stage 4 before restarting services.
    fs::write(&target_af, "#!/bin/sh\nkill -KILL $$\n").unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep_sig = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect("signal-killed rollback target must fall back cleanly");
    assert!(!rep_sig.any_changes());

    fs::write(
        &target_af,
        "#!/bin/sh\necho 'thread main panicked' >&2\nexit 101\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep_panic = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect("panicking rollback target must fall back cleanly");
    assert!(!rep_panic.any_changes());

    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"cli\",\"action\":\"parse\",\"exit_code\":2,\"message\":\"unknown option for \\x27af release reconcile-transcode\\x27: --future-flag\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let rep_opt = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect("unknown-option rollback target must fall back cleanly");
    assert!(!rep_opt.any_changes());

    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(log_text.contains("Rollback target release reconciler"));
    assert!(log_text.contains("Rollback target release CLI validation failed"));
    assert!(log_text.contains("exited abnormally"));

    // 5. `handoff_config_error` fails closed on Stage 3 forward deploy, but falls back cleanly
    // on Stage 4 rollback so cross-version config mismatches never strand services.
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"error\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":2,\"error_kind\":\"handoff_config_error\",\"message\":\"release engine error: disallowed config key\"}' >&2\n\
         exit 2\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();
    let stage3_cfg_err = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect_err("handoff_config_error must still fail closed on forward Stage 3 deploy");
    assert!(stage3_cfg_err.to_string().contains("disallowed config key"));
    let rb_cfg_rep = crate::health::reconcile_peer_transcode_state_for_rollback(&cfg)
        .expect("handoff_config_error must fall back cleanly on Stage 4 rollback");
    assert!(!rb_cfg_rep.any_changes());
}

#[cfg(unix)]
#[test]
fn stage3_reconcile_handoff_handles_trailing_slash_current_link_and_symlink_target() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("stage3-handoff-trailing-slash");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    let rel_dir = cfg.releases_dir.join("1700000500");
    fs::create_dir_all(rel_dir.join("bin")).unwrap();
    let target_af = rel_dir.join("bin/af");
    fs::write(
        &target_af,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"status\":\"ok\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"exit_code\":0,\"message\":\"ok\",\"data\":{\"enabled_apps\":[],\"changed_apps\":[]}}'\n",
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();

    // Symlink target with trailing slash AND `CURRENT_LINK` with trailing slash.
    let target_with_slash = format!("{}/", rel_dir.display());
    std::os::unix::fs::symlink(&target_with_slash, &cfg.current_link).unwrap();
    cfg.current_link = PathBuf::from(format!("{}/", cfg.current_link.display()));
    cfg.releases_dir = PathBuf::from(format!("{}/", cfg.releases_dir.display()));

    let resolved = crate::health::resolve_active_release_af_binary(&cfg)
        .expect("trailing slashes on current_link and target must normalize cleanly")
        .expect("target bin/af must be resolved");
    assert_eq!(resolved, target_af);

    let rep = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg)
        .expect("handoff must succeed with trailing-slash current_link and symlink target");
    assert!(!rep.any_changes());
}

#[cfg(unix)]
#[test]
fn prune_never_deletes_release_referenced_by_enabled_unit_execstart_or_dropin() {
    use std::os::unix::fs::symlink;

    let sb = TempSandbox::new("prune-protect-unit-execstart");
    let cfg = ReleaseConfig::for_root(sb.path());
    for epoch in [
        "1700000100",
        "1700000200",
        "1700000300",
        "1700000400",
        "1700000500",
    ] {
        fs::create_dir_all(cfg.releases_dir.join(epoch).join("bin")).unwrap();
    }
    symlink(cfg.releases_dir.join("1700000500"), &cfg.current_link).unwrap();
    crate::symlink::write_previous_release(&cfg.releases_dir, &cfg.releases_dir.join("1700000400"))
        .unwrap();

    fs::create_dir_all(&cfg.systemd_units_dst).unwrap();
    let wants_dir = cfg.systemd_units_dst.join("multi-user.target.wants");
    fs::create_dir_all(&wants_dir).unwrap();

    // 1. Enabled worker unit pinning epoch 1700000100 (using logical /opt/AetherFlow/releases path).
    let worker_unit = cfg.systemd_units_dst.join("af-transcode-worker.service");
    fs::write(
        &worker_unit,
        "[Unit]\nDescription=Pinned Worker\n[Service]\nExecStart=/opt/AetherFlow/releases/1700000100/bin/af-transcode worker\n",
    )
    .unwrap();
    symlink(&worker_unit, wants_dir.join("af-transcode-worker.service")).unwrap();

    // 2. Enabled unit whose drop-in overrides ExecStart to pin epoch 1700000200.
    let custom_unit = cfg.systemd_units_dst.join("custom-helper.service");
    fs::write(
        &custom_unit,
        "[Unit]\nDescription=Helper\n[Service]\nExecStart=/bin/true\n",
    )
    .unwrap();
    let custom_dropin_dir = cfg.systemd_units_dst.join("custom-helper.service.d");
    fs::create_dir_all(&custom_dropin_dir).unwrap();
    fs::write(
        custom_dropin_dir.join("override.conf"),
        format!(
            "[Service]\nExecStart=\nExecStart=-{}/1700000200/bin/af-transcode worker\n",
            cfg.releases_dir.display()
        ),
    )
    .unwrap();
    symlink(&custom_unit, wants_dir.join("custom-helper.service")).unwrap();

    // 3. Disabled unit referencing epoch 1700000300 (NOT in *.wants -> must NOT block pruning).
    fs::write(
        cfg.systemd_units_dst.join("disabled-helper.service"),
        "[Unit]\nDescription=Disabled\n[Service]\nExecStart=/opt/AetherFlow/releases/1700000300/bin/af-transcode worker\n",
    )
    .unwrap();

    let protected = crate::symlink::collect_enabled_unit_referenced_releases(
        &cfg.systemd_units_dst,
        &cfg.releases_dir,
        Some(std::path::Path::new("/opt/AetherFlow/releases")),
        false,
    );
    let canon_100 =
        crate::symlink::canonicalize_preserve_normal(&cfg.releases_dir.join("1700000100"));
    let canon_200 =
        crate::symlink::canonicalize_preserve_normal(&cfg.releases_dir.join("1700000200"));
    let canon_300 =
        crate::symlink::canonicalize_preserve_normal(&cfg.releases_dir.join("1700000300"));
    assert_eq!(
        protected.get(&canon_100),
        Some(&vec!["af-transcode-worker.service".to_string()])
    );
    assert_eq!(
        protected.get(&canon_200),
        Some(&vec!["custom-helper.service".to_string()])
    );
    assert!(!protected.contains_key(&canon_300));

    let mut pruned = Vec::new();
    crate::symlink::prune_old_releases_with_protected(
        &cfg.releases_dir,
        &cfg.current_link,
        3,
        &protected,
        Some(&cfg.log_file),
        &mut pruned,
    )
    .unwrap();

    assert!(
        cfg.releases_dir.join("1700000100").is_dir(),
        "release referenced by enabled af-transcode-worker.service must NEVER be pruned"
    );
    assert!(
        cfg.releases_dir.join("1700000200").is_dir(),
        "release referenced by enabled unit drop-in ExecStart must NEVER be pruned"
    );
    assert!(
        !cfg.releases_dir.join("1700000300").exists(),
        "release referenced only by a disabled unit should still be pruned"
    );
    assert_eq!(pruned, vec![cfg.releases_dir.join("1700000300")]);
    let log_text = fs::read_to_string(&cfg.log_file).unwrap();
    assert!(log_text.contains("Skipping prune of release"));
    assert!(log_text.contains("af-transcode-worker.service"));
    assert!(log_text.contains("custom-helper.service"));
}

#[cfg(unix)]
#[test]
fn post_deploy_worker_socket_check_enforces_active_and_warns_enabled_inactive() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    // Keep the Unix domain socket path well below Linux SUN_LEN (108 bytes)
    // even when TMPDIR points to a deeper scratch directory.
    let sb = TempSandbox::new("wsock");
    let log_file = sb.path().join("deploy.log");
    let fake_systemctl = sb.path().join("systemctl");
    let sock_path = sb.path().join("w.sock");

    let write_ctl = |active_rc: i32, enabled_state: &str| {
        fs::write(
            &fake_systemctl,
            format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                   is-active) exit {active_rc} ;;\n\
                   is-enabled) echo '{enabled_state}'; [ '{enabled_state}' = 'disabled' ] && exit 1 || exit 0 ;;\n\
                 esac\n\
                 exit 0\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    };

    // 1. Disabled + inactive -> Skipped even when socket is absent.
    write_ctl(3, "disabled");
    let skipped = crate::health::verify_transcode_worker_socket_ready_with_bin(
        &fake_systemctl,
        &sock_path,
        true,
        Duration::from_millis(10),
        Duration::from_millis(5),
        Some(&log_file),
    )
    .unwrap();
    assert_eq!(skipped, crate::health::WorkerSocketCheckOutcome::Skipped);

    // 2. Enabled + inactive + socket missing -> MissingWarned (does not fail deploy).
    write_ctl(3, "enabled");
    let warned = crate::health::verify_transcode_worker_socket_ready_with_bin(
        &fake_systemctl,
        &sock_path,
        true,
        Duration::from_millis(10),
        Duration::from_millis(5),
        Some(&log_file),
    )
    .unwrap();
    assert_eq!(
        warned,
        crate::health::WorkerSocketCheckOutcome::MissingWarned
    );
    assert!(fs::read_to_string(&log_file)
        .unwrap()
        .contains("Post-deploy check WARNING"));

    // 3. Active + socket missing -> Error (fails deploy).
    write_ctl(0, "enabled");
    let err = crate::health::verify_transcode_worker_socket_ready_with_bin(
        &fake_systemctl,
        &sock_path,
        true,
        Duration::from_millis(10),
        Duration::from_millis(5),
        Some(&log_file),
    )
    .expect_err("active worker without worker.sock must fail post-deploy check");
    assert!(err.to_string().contains("worker socket"));

    // 4. Active + real Unix socket present -> Present (PASSED).
    let _listener = UnixListener::bind(&sock_path).unwrap();
    let present = crate::health::verify_transcode_worker_socket_ready_with_bin(
        &fake_systemctl,
        &sock_path,
        true,
        Duration::from_millis(10),
        Duration::from_millis(5),
        Some(&log_file),
    )
    .unwrap();
    assert_eq!(present, crate::health::WorkerSocketCheckOutcome::Present);
    assert!(fs::read_to_string(&log_file)
        .unwrap()
        .contains("Post-deploy check PASSED"));
}

#[cfg(unix)]
#[test]
fn reconciled_worker_unit_includes_start_limit_and_syslog_identifier() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let sb = TempSandbox::new("worker-unit-start-limit");
    let cfg = ReleaseConfig::for_root(sb.path());
    let rel = cfg.releases_dir.join("1700000900");
    fs::create_dir_all(rel.join("bin")).unwrap();
    let bin = rel.join("bin/af-transcode");
    fs::write(&bin, b"af-transcode").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&rel, &cfg.current_link).unwrap();

    fs::create_dir_all(&cfg.systemd_units_dst).unwrap();
    let worker_unit = cfg.systemd_units_dst.join("af-transcode-worker.service");
    fs::write(
        &worker_unit,
        format!(
            "{}\n[Unit]\nDescription=Old Worker\n[Service]\nUser=jellyfin\nExecStart=/opt/AetherFlow/releases/1700000001/bin/af-transcode worker\n",
            af_models::peer_managed::PEER_MANAGED_HEADER
        ),
    )
    .unwrap();

    let report = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(report.worker_unit_changed);
    let text = fs::read_to_string(&worker_unit).unwrap();
    assert!(text.contains("StartLimitIntervalSec=120\n"));
    assert!(text.contains("StartLimitBurst=5\n"));
    assert!(text.contains("SyslogIdentifier=af-transcode-worker\n"));
    assert!(text.contains("ExecStart=/opt/AetherFlow/current/bin/af-transcode worker\n"));
}
