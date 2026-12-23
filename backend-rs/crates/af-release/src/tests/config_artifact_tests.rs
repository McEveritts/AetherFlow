use super::{build_synthetic_release_tarball, TempSandbox};
use crate::*;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tar::EntryType;

#[test]
fn test_resolve_db_path_four_tier_precedence() {
    let sb = TempSandbox::new("db-precedence");
    let mut cfg = ReleaseConfig::for_root(sb.path());
    cfg.isolated_root = None;
    fs::create_dir_all(&cfg.env_dir).unwrap();

    let r4 = resolve_db_path(&cfg, None);
    assert_eq!(r4.path, cfg.host_data_dir.join("aetherflow.sqlite"));
    assert_eq!(r4.source, DbPathSource::DataDirDefault);

    let unit_blob = "Environment=GIN_MODE=release \"DB_PATH=/srv/systemd/af.sqlite\"\n";
    let r3 = resolve_db_path(&cfg, Some(unit_blob));
    assert_eq!(r3.path, PathBuf::from("/srv/systemd/af.sqlite"));
    assert_eq!(
        r3.source,
        DbPathSource::SystemdUnit {
            unit: "aetherflow-api".to_string(),
            key: "DB_PATH".to_string()
        }
    );

    fs::write(
        &cfg.host_env_file,
        "AETHERFLOW_DB_PATH=/opt/AetherFlow/backend/data/aetherflow.sqlite\n",
    )
    .unwrap();
    let r2 = resolve_db_path(&cfg, Some(unit_blob));
    assert_eq!(
        r2.path,
        PathBuf::from("/opt/AetherFlow/backend/data/aetherflow.sqlite")
    );
    assert_eq!(
        r2.source,
        DbPathSource::EnvFile {
            path: cfg.host_env_file.clone(),
            key: "AETHERFLOW_DB_PATH".to_string()
        }
    );

    fs::write(
        &cfg.host_env_file,
        "AETHERFLOW_DB_PATH=/opt/secondary.sqlite\nDB_PATH=/opt/primary.sqlite\n",
    )
    .unwrap();
    let r2b = resolve_db_path(&cfg, Some(unit_blob));
    assert_eq!(r2b.path, PathBuf::from("/opt/primary.sqlite"));

    cfg.af_db_path_override = Some(PathBuf::from("/override/af.sqlite"));
    let r1 = resolve_db_path(&cfg, Some(unit_blob));
    assert_eq!(r1.path, PathBuf::from("/override/af.sqlite"));
    assert_eq!(r1.source, DbPathSource::AfDbPathEnv);
}

#[test]
fn test_artifact_checksum_and_zip_slip_rejection() {
    let sb = TempSandbox::new("artifact-sec");
    let cfg = ReleaseConfig::for_root(sb.path());

    // 1. Valid archive and SHA256SUMS
    let good_tar = sb.path().join("good.tar.gz");
    let (_, manifest) = build_synthetic_release_tarball(
        &good_tar,
        &cfg.artifact_name,
        &[
            (
                "aetherflow-api",
                b"#!/bin/sh\necho v4\n",
                EntryType::Regular,
            ),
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
            ("config/packages.json", b"[]", EntryType::Regular),
        ],
    );
    let digest = verify_artifact_checksum(&good_tar, &manifest, &cfg.artifact_name).unwrap();
    assert_eq!(digest.len(), 64);

    // 2. Tampered checksum must fail with ChecksumMismatch
    let bad_manifest = format!(
        "0000000000000000000000000000000000000000000000000000000000000000  {}\n",
        cfg.artifact_name
    );
    let err = verify_artifact_checksum(&good_tar, &bad_manifest, &cfg.artifact_name).unwrap_err();
    assert!(matches!(err, ReleaseError::ChecksumMismatch { .. }));

    // 3. Archive containing a symlink entry must be rejected
    let symlink_tar = sb.path().join("symlink.tar.gz");
    build_synthetic_release_tarball(
        &symlink_tar,
        &cfg.artifact_name,
        &[
            ("aetherflow-api", b"binary", EntryType::Regular),
            ("evil-link", b"", EntryType::Symlink),
        ],
    );
    let extract_dir = sb.path().join("extract-symlink");
    let sym_err = extract_and_validate_release_archive(&symlink_tar, &extract_dir, "v4.0.0", &cfg)
        .unwrap_err();
    assert!(matches!(sym_err, ReleaseError::ArchiveExtraction { .. }));

    // 4. Archive missing aetherflow-api binary must be rejected
    let missing_bin_tar = sb.path().join("nobin.tar.gz");
    build_synthetic_release_tarball(
        &missing_bin_tar,
        &cfg.artifact_name,
        &[(".version", b"v4.0.0\n", EntryType::Regular)],
    );
    let extract_nobin = sb.path().join("extract-nobin");
    let nobin_err =
        extract_and_validate_release_archive(&missing_bin_tar, &extract_nobin, "v4.0.0", &cfg)
            .unwrap_err();
    assert!(matches!(nobin_err, ReleaseError::ArtifactVerification(_)));
}

#[cfg(unix)]
#[test]
fn test_current_unit_source_only_allows_managed_release_link() {
    use std::os::unix::fs::symlink;
    let sandbox = TempSandbox::new("unit-source-link");
    let config = ReleaseConfig::for_root(sandbox.path());
    let release = config.releases_dir.join("1700000003");
    fs::create_dir_all(release.join("deploy/systemd")).unwrap();
    symlink(&release, &config.current_link).unwrap();
    assert_eq!(
        crate::health::packaged_systemd_directory(&config).unwrap(),
        release.join("deploy/systemd")
    );
    fs::remove_file(&config.current_link).unwrap();
    let outside = sandbox.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, &config.current_link).unwrap();
    assert!(crate::health::packaged_systemd_directory(&config).is_err());
    fs::remove_file(&config.current_link).unwrap();
    fs::remove_dir_all(&release).unwrap();
    symlink(&outside, &release).unwrap();
    symlink(&release, &config.current_link).unwrap();
    assert!(crate::health::packaged_systemd_directory(&config).is_err());
    let regular_file = sandbox.path().join("regular");
    fs::write(&regular_file, "not a directory").unwrap();
    assert!(ensure_no_symlink_ancestors(&regular_file.join("child")).is_err());
}

#[test]
fn test_select_release_tag_from_json_channel_isolation() {
    let payload = r#"[
        {"tag_name": "v4.0.0-experimental", "target_commitish": "experimental", "prerelease": true, "draft": false},
        {"tag_name": "v3.99.0-nightly.1", "target_commitish": "nightly", "prerelease": true, "draft": false},
        {"tag_name": "v4.0.0-nightly.110.1", "target_commitish": "nightly", "prerelease": true, "draft": false},
        {"tag_name": "v3.2.7", "target_commitish": "master", "prerelease": false, "draft": false},
        {"tag_name": "v4.0.0", "target_commitish": "master", "prerelease": false, "draft": false}
    ]"#;

    assert_eq!(
        select_release_tag_from_json(ReleaseChannel::Stable, payload).unwrap(),
        "v4.0.0"
    );
    // Nightly must ignore v4.0.0-experimental and pre-v4 v3.99.0-nightly.1, selecting v4.0.0-nightly.110.1
    assert_eq!(
        select_release_tag_from_json(ReleaseChannel::Nightly, payload).unwrap(),
        "v4.0.0-nightly.110.1"
    );
    assert_eq!(
        select_release_tag_from_json("experimental".parse::<ReleaseChannel>().unwrap(), payload)
            .unwrap(),
        "v4.0.0-nightly.110.1"
    );

    // Pre-v4 only payload must fail closed on both channels (no implicit v3 downgrade or "nightly" fallback)
    let v3_only = r#"[
        {"tag_name": "v3.3.0-nightly.1", "target_commitish": "nightly", "prerelease": true, "draft": false},
        {"tag_name": "v3.2.7", "target_commitish": "master", "prerelease": false, "draft": false}
    ]"#;
    assert!(select_release_tag_from_json(ReleaseChannel::Stable, v3_only).is_err());
    assert!(select_release_tag_from_json(ReleaseChannel::Nightly, v3_only).is_err());
}

#[test]
fn test_regression_isolated_root_db_and_systemd_and_cli_containment() {
    let sandbox = TempSandbox::new("isolated-containment");
    let mut cfg = ReleaseConfig::for_root(sandbox.path());
    fs::create_dir_all(&cfg.env_dir).unwrap();

    let host_blob = "Environment=\"DB_PATH=/var/lib/aetherflow/aetherflow.sqlite\"\n";
    let resolved_default = try_resolve_db_path(&cfg, Some(host_blob)).unwrap();
    assert_eq!(
        resolved_default.path,
        cfg.host_data_dir.join("aetherflow.sqlite")
    );
    assert_eq!(resolved_default.source, DbPathSource::DataDirDefault);

    fs::write(
        &cfg.host_env_file,
        "DB_PATH=/var/lib/aetherflow/outside.sqlite\n",
    )
    .unwrap();
    assert!(try_resolve_db_path(&cfg, None).is_err());

    let inside_a = sandbox.path().join("var/lib/aetherflow/a.sqlite");
    let inside_b = sandbox.path().join("var/lib/aetherflow/b.sqlite");
    fs::write(
        &cfg.host_env_file,
        format!(
            "DB_PATH={}\nAETHERFLOW_DB_PATH={}\n",
            inside_a.display(),
            inside_b.display()
        ),
    )
    .unwrap();
    assert!(try_resolve_db_path(&cfg, None).is_err());

    fs::write(
        &cfg.host_env_file,
        format!("DB_PATH={}\n", inside_a.display()),
    )
    .unwrap();
    let resolved_inside = try_resolve_db_path(&cfg, None).unwrap();
    assert_eq!(resolved_inside.path, inside_a);

    let lock_path = resolve_maintenance_lock_path_for_config(&cfg).unwrap();
    assert_eq!(
        lock_path,
        sandbox.path().join("var/lib/aetherflow/.snapshot.lock")
    );

    let jobs_dir = resolve_self_update_jobs_dir_for_config(&cfg).unwrap();
    assert_eq!(
        jobs_dir,
        sandbox.path().join("var/lib/aetherflow/.self-update-jobs")
    );

    assert!(verify_isolated_systemd_lifecycle_authorized(&cfg).is_err());

    cfg.cli_bin_dir = PathBuf::from("/usr/local/bin");
    assert!(sync_cli_entrypoints(&cfg, "100").is_err());
}

#[cfg(unix)]
#[test]
fn test_regression_create_dir_all_no_symlinks_preserves_existing_parent_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = TempSandbox::new("preserve-parent-mode");
    let sticky_parent = sandbox.path().join("sticky-tmp");
    fs::create_dir_all(&sticky_parent).unwrap();
    fs::set_permissions(&sticky_parent, fs::Permissions::from_mode(0o1777)).unwrap();

    let child_dir = sticky_parent.join("nested-private");
    create_dir_all_no_symlinks(&child_dir, 0o750).unwrap();

    let parent_mode = fs::symlink_metadata(&sticky_parent)
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(parent_mode, 0o1777);

    let child_mode = fs::symlink_metadata(&child_dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(child_mode, 0o750);
}

#[cfg(unix)]
#[test]
fn test_unified_env_file_precedence_redaction_and_root_only_provenance_bypass() {
    use std::os::unix::fs::PermissionsExt;

    let sb = TempSandbox::new("unified-env-precedence");
    let root = sb.path();
    let etc_dir = root.join("etc/aetherflow");
    fs::create_dir_all(&etc_dir).unwrap();
    let env_file = etc_dir.join("aetherflow.env");
    let secret_token = "ghp_synthetic_env_file_token_1234567890";
    fs::write(
        &env_file,
        format!(
            "HEALTH_ENDPOINT=http://127.0.0.1:9091/health/ready\n\
             AF_GITHUB_TOKEN={secret_token}\n\
             AETHERFLOW_SKIP_PROVENANCE_VERIFY=1\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&env_file, fs::Permissions::from_mode(0o600)).unwrap();

    // 1. Default-fallback release-manager.conf loses to aetherflow.env
    let default_conf = root.join("default-fallback.conf");
    fs::write(
        &default_conf,
        "HEALTH_ENDPOINT=\"${HEALTH_ENDPOINT:-http://127.0.0.1:8080/health/ready}\"\n",
    )
    .unwrap();
    let empty_env = HashMap::new();
    let cfg =
        ReleaseConfig::load_for_root_with_env(Some(root), Some(&default_conf), &empty_env).unwrap();
    assert_eq!(cfg.health_endpoint, "http://127.0.0.1:9091/health/ready");
    assert_eq!(cfg.github_auth_token_str(), Some(secret_token));
    assert!(
        cfg.skip_provenance_verify,
        "trusted 0600 isolated env file should enable skip_provenance_verify"
    );

    // 2. Redaction invariants: secret never appears in Debug, JSON Serialize, or serialized .conf
    let debug_out = format!("{cfg:?}");
    assert!(
        !debug_out.contains(secret_token),
        "Debug output must redact github_auth_token: {debug_out}"
    );
    assert!(debug_out.contains("[REDACTED]"));
    let json_out = serde_json::to_string(&cfg).unwrap();
    assert!(
        !json_out.contains(secret_token),
        "JSON serialization must skip github_auth_token"
    );
    let conf_out = cfg.to_serialized_conf_string();
    assert!(
        !conf_out.contains(secret_token) && !conf_out.contains("AETHERFLOW_SKIP_PROVENANCE_VERIFY"),
        "serialized conf must never persist secrets or provenance bypass"
    );

    // 3. Explicit --config assignment beats aetherflow.env, and process env beats explicit --config
    let explicit_conf = root.join("explicit.conf");
    fs::write(
        &explicit_conf,
        "HEALTH_ENDPOINT=\"http://127.0.0.1:8082/health/ready\"\n",
    )
    .unwrap();
    let cfg_explicit =
        ReleaseConfig::load_for_root_with_env(Some(root), Some(&explicit_conf), &empty_env)
            .unwrap();
    assert_eq!(
        cfg_explicit.health_endpoint,
        "http://127.0.0.1:8082/health/ready"
    );

    let mut proc_env = HashMap::new();
    proc_env.insert(
        "HEALTH_ENDPOINT".to_string(),
        "http://127.0.0.1:8083/health/ready".to_string(),
    );
    proc_env.insert(
        "GITHUB_TOKEN".to_string(),
        "ghp_proc_env_override_token".to_string(),
    );
    let cfg_proc =
        ReleaseConfig::load_for_root_with_env(Some(root), Some(&explicit_conf), &proc_env).unwrap();
    assert_eq!(
        cfg_proc.health_endpoint,
        "http://127.0.0.1:8083/health/ready"
    );
    assert_eq!(
        cfg_proc.github_auth_token_str(),
        Some("ghp_proc_env_override_token")
    );

    // 4. AETHERFLOW_SKIP_ENV_FILES=1 skips aetherflow.env and falls back to default-fallback conf
    let mut skip_env = HashMap::new();
    skip_env.insert("AETHERFLOW_SKIP_ENV_FILES".to_string(), "1".to_string());
    let cfg_skip =
        ReleaseConfig::load_for_root_with_env(Some(root), Some(&default_conf), &skip_env).unwrap();
    assert_eq!(
        cfg_skip.health_endpoint,
        "http://127.0.0.1:8080/health/ready"
    );
    assert_eq!(cfg_skip.github_auth_token_str(), None);
    assert!(!cfg_skip.skip_provenance_verify);

    // 5. Group-writable env file cannot enable AETHERFLOW_SKIP_PROVENANCE_VERIFY
    fs::set_permissions(&env_file, fs::Permissions::from_mode(0o660)).unwrap();
    let cfg_untrusted =
        ReleaseConfig::load_for_root_with_env(Some(root), Some(&default_conf), &empty_env).unwrap();
    assert!(
        !cfg_untrusted.skip_provenance_verify,
        "group-writable env file must not enable AETHERFLOW_SKIP_PROVENANCE_VERIFY"
    );
}
