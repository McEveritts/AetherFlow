use super::{
    build_synthetic_release_tarball, legacy_completed_manifest, seed_valid_sqlite_db,
    MockArtifactProvider, MockHealthProber, MockLifecycle, TempSandbox,
};
use crate::*;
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

// ── Safety Review Regression Tests ──────────────────────────────────────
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

/// Writes an AetherFlow-managed `20-aetherflow-transcode.conf` drop-in for `unit`.
#[cfg(unix)]
fn seed_managed_app_dropin(cfg: &ReleaseConfig, unit: &str) -> PathBuf {
    let dropin_dir = cfg.systemd_units_dst.join(format!("{unit}.d"));
    fs::create_dir_all(&dropin_dir).unwrap();
    fs::write(
        dropin_dir.join("20-aetherflow-transcode.conf"),
        format!(
            "{}\n[Service]\n",
            af_models::peer_managed::PEER_MANAGED_HEADER
        ),
    )
    .unwrap();
    dropin_dir
}

#[cfg(unix)]
#[test]
fn custom_transcode_shim_path_is_refreshed_and_rendered_everywhere() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    let mode_of = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    let sb = TempSandbox::new("custom-transcode-shim");
    let custom_shim = sb.path().join("opt/media-tools/100%/ffmpeg");
    let env = HashMap::from([(
        "TRANSCODE_SHIM_PATH".to_string(),
        custom_shim.to_string_lossy().into_owned(),
    )]);
    let cfg = ReleaseConfig::load_for_root_with_env(Some(sb.path()), None, &env).unwrap();
    assert_eq!(
        crate::health::resolve_transcode_shim_path(&cfg),
        custom_shim
    );

    let release = cfg.releases_dir.join("1700000100");
    fs::create_dir_all(release.join("bin")).unwrap();
    fs::write(release.join("bin/af-transcode"), b"new-shim").unwrap();
    std::os::unix::fs::symlink(&release, &cfg.current_link).unwrap();

    // A shim left at the default location is not the configured one and must be ignored.
    let default_shim = sb.path().join("usr/lib/aetherflow/transcode/ffmpeg");
    fs::create_dir_all(default_shim.parent().unwrap()).unwrap();
    fs::write(&default_shim, b"default-location-shim").unwrap();
    assert!(!crate::health::ensure_transcode_shim_dirs_traversable(&cfg).unwrap());
    assert!(!crate::health::refresh_installed_transcode_shim(&cfg).unwrap());

    let shim_dir = custom_shim.parent().unwrap();
    let tools_dir = shim_dir.parent().unwrap();
    let opt_dir = tools_dir.parent().unwrap();
    fs::create_dir_all(shim_dir).unwrap();
    fs::write(&custom_shim, b"old-shim").unwrap();
    for dir in [shim_dir, tools_dir, opt_dir] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(crate::health::ensure_transcode_shim_dirs_traversable(&cfg).unwrap());
    assert_eq!(mode_of(shim_dir), 0o711);
    assert_eq!(mode_of(tools_dir), 0o711);
    assert_eq!(mode_of(opt_dir), 0o700, "higher ancestors stay untouched");

    assert!(crate::health::refresh_installed_transcode_shim(&cfg).unwrap());
    assert_eq!(fs::read(&custom_shim).unwrap(), b"new-shim");
    assert_eq!(fs::read(&default_shim).unwrap(), b"default-location-shim");

    let jellyfin_dir = seed_managed_app_dropin(&cfg, "jellyfin.service");
    let silo_unit = af_models::transcode_apps::TranscodeAppId::Silo
        .descriptor()
        .service_unit;
    let silo_dir = seed_managed_app_dropin(&cfg, silo_unit);
    let report = crate::health::reconcile_peer_transcode_state(&cfg).unwrap();
    assert!(report.jellyfin_dropin_changed);

    // Unit files expand `%` specifiers, environment files do not. Both use the logical path.
    let jellyfin_conf =
        fs::read_to_string(jellyfin_dir.join("20-aetherflow-transcode.conf")).unwrap();
    assert!(
        jellyfin_conf.contains("Environment=JELLYFIN_FFMPEG=/opt/media-tools/100%%/ffmpeg\n"),
        "{jellyfin_conf}"
    );
    let jellyfin_env =
        fs::read_to_string(jellyfin_dir.join("20-aetherflow-transcode.env")).unwrap();
    assert!(
        jellyfin_env.contains("JELLYFIN_FFMPEG_OPT=--ffmpeg=/opt/media-tools/100%/ffmpeg\n"),
        "{jellyfin_env}"
    );
    let silo_env = fs::read_to_string(silo_dir.join("20-aetherflow-transcode.env")).unwrap();
    assert!(
        silo_env.contains("=/opt/media-tools/100%/ffmpeg\n"),
        "{silo_env}"
    );
    for rendered in [&jellyfin_conf, &jellyfin_env, &silo_env] {
        assert!(!rendered.contains("/usr/lib/aetherflow/transcode/ffmpeg"));
        assert!(!rendered.contains(sb.path().to_str().unwrap()));
    }
    assert!(!crate::health::reconcile_peer_transcode_state(&cfg)
        .unwrap()
        .any_changes());
}

#[cfg(unix)]
#[test]
fn transcode_shim_dir_modes_never_change_at_or_above_isolated_root() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("shim-dir-boundary");
    let outer = sb.path().join("outer");
    let root = outer.join("root");
    fs::create_dir_all(&root).unwrap();
    let mut cfg = ReleaseConfig::for_root(&root);
    cfg.transcode_shim_path = root.join("ffmpeg");
    fs::write(&cfg.transcode_shim_path, b"shim").unwrap();
    for dir in [&outer, &root] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }

    assert!(!crate::health::ensure_transcode_shim_dirs_traversable(&cfg).unwrap());
    for dir in [&outer, &root] {
        assert_eq!(
            fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[cfg(unix)]
#[test]
fn custom_transcode_shim_path_skips_target_release_handoff() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("custom-shim-handoff");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    let release = cfg.releases_dir.join("1700000200");
    fs::create_dir_all(release.join("bin")).unwrap();
    std::os::unix::fs::symlink(&release, &cfg.current_link).unwrap();
    let seen_shim = sb.path().join("child-saw-shim-path");
    let target_af = release.join("bin/af");
    fs::write(
        &target_af,
        format!(
            "#!/bin/sh\n\
             printf '%s' \"$TRANSCODE_SHIM_PATH\" > '{}'\n\
             printf '%s\\n' '{{\"status\":\"ok\",\"domain\":\"release\",\"action\":\"reconcile-transcode\",\"data\":{{}}}}'\n",
            seen_shim.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&target_af, fs::Permissions::from_mode(0o755)).unwrap();

    // Default path: the target release reconciles and is told which shim path is in effect.
    crate::health::reconcile_peer_transcode_state_for_active_release(&cfg).unwrap();
    assert_eq!(
        fs::read_to_string(&seen_shim).unwrap(),
        cfg.transcode_shim_path.to_string_lossy()
    );
    fs::remove_file(&seen_shim).unwrap();

    // Custom path: a target that predates TRANSCODE_SHIM_PATH would render the default again.
    cfg.transcode_shim_path = sb.path().join("opt/media-tools/ffmpeg");
    let dropin_dir = seed_managed_app_dropin(&cfg, "jellyfin.service");
    let active = crate::health::reconcile_peer_transcode_state_for_active_release(&cfg).unwrap();
    assert!(active.jellyfin_dropin_changed);
    crate::health::reconcile_peer_transcode_state_for_rollback(&cfg).unwrap();
    assert!(!seen_shim.exists(), "target release CLI must not run");
    assert!(
        fs::read_to_string(dropin_dir.join("20-aetherflow-transcode.conf"))
            .unwrap()
            .contains("Environment=JELLYFIN_FFMPEG=/opt/media-tools/ffmpeg\n")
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
