use super::{create_sample_wal_database, TempTestDir};
use crate::*;
use flate2::write::GzEncoder;
use flate2::Compression;
use rusqlite::Connection;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[test]
fn sqlite_snapshot_vacuum_into_and_online_backup_produce_verified_snapshots() {
    let tmp = TempTestDir::new("sqlite-snap");
    let live_db = tmp.path().join("live/aetherflow.sqlite");
    create_sample_wal_database(&live_db);

    // Keep an active connection with uncommitted/committed state to simulate live WAL operation
    let writer_conn = Connection::open(&live_db).unwrap();
    writer_conn
        .execute("INSERT INTO users (id, username) VALUES (3, 'alice')", [])
        .unwrap();
    writer_conn
        .execute_batch(
            // Long enough that its deletion leaves a free page behind.
            "CREATE TABLE active_sessions (jti TEXT PRIMARY KEY);
             INSERT INTO active_sessions VALUES ('signed-in');
             INSERT INTO active_sessions VALUES (hex(zeroblob(8192)) || 'signed-out');
             DELETE FROM active_sessions WHERE jti != 'signed-in';",
        )
        .unwrap();

    // 1. Test VACUUM INTO snapshot
    let snap_vacuum = tmp.path().join("backups/aetherflow_vacuum.sqlite");
    let receipt_vac = snapshot_sqlite_database(
        &live_db,
        &snap_vacuum,
        "aetherflow_vacuum.sqlite",
        &SnapshotOptions {
            method: SnapshotMethod::VacuumInto,
            busy_timeout: Duration::from_secs(5),
            ..Default::default()
        },
    )
    .expect("VACUUM INTO snapshot should succeed");

    assert!(receipt_vac.snapshot_path.is_file());
    assert!(receipt_vac.sidecar_path.is_file());
    assert_eq!(receipt_vac.metadata.capture_method, "vacuum_into");
    assert_eq!(receipt_vac.metadata.sqlite_user_version, 42);
    assert_eq!(receipt_vac.metadata.integrity_check.to_lowercase(), "ok");

    // Verify the snapshot has all 3 rows and passes sidecar verification
    let check_vac = verify_file_with_sidecar(&snap_vacuum).unwrap();
    assert!(check_vac.verified);
    let ro_conn = Connection::open(&snap_vacuum).unwrap();
    let count: i64 = ro_conn
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);
    drop(ro_conn);

    // 2. Test Online Backup API snapshot
    let snap_online = tmp.path().join("backups/aetherflow_online.sqlite");
    let receipt_online = snapshot_sqlite_database(
        &live_db,
        &snap_online,
        "aetherflow_online.sqlite",
        &SnapshotOptions {
            method: SnapshotMethod::OnlineBackupApi,
            busy_timeout: Duration::from_secs(5),
            pages_per_step: 64,
            step_pause: Duration::from_millis(1),
            trusted_source_uid: None,
        },
    )
    .expect("Online Backup API snapshot should succeed");

    assert_eq!(receipt_online.metadata.capture_method, "online_backup_api");
    assert_eq!(receipt_online.metadata.sqlite_user_version, 42);
    verify_file_with_sidecar(&snap_online).unwrap();

    // Restoring either snapshot must not sign anyone back in.
    let sessions = |path: &Path| -> i64 {
        Connection::open(path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM active_sessions", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(sessions(&live_db), 1);
    assert_eq!(sessions(&snap_vacuum), 0);
    assert_eq!(sessions(&snap_online), 0);
    for snapshot in [&snap_vacuum, &snap_online] {
        let raw = fs::read(snapshot).unwrap();
        for session in ["signed-in", "signed-out"] {
            assert!(
                !raw.windows(session.len())
                    .any(|bytes| bytes == session.as_bytes()),
                "{session} is still in {}",
                snapshot.display()
            );
        }
    }
}

#[test]
fn sha256_sidecar_verification_detects_tampering_and_supports_gnu_and_bare_formats() {
    let tmp = TempTestDir::new("sha256");
    let artifact = tmp.path().join("aetherflow_2026-10-31.sqlite");
    fs::write(&artifact, b"consistent-sqlite-snapshot-bytes").unwrap();

    let (sidecar, digest, size) = write_sha256_sidecar(&artifact).unwrap();
    assert_eq!(size, 32);
    assert!(sidecar.is_file());

    // Verify GNU coreutils format (`<hex>  <filename>`)
    let verified = verify_file_with_sidecar(&artifact).unwrap();
    assert_eq!(verified.expected_sha256, digest);
    assert_eq!(verified.actual_sha256, digest);

    // Verify bare `<hex>\n` format emitted by af-api / af-services
    fs::write(&sidecar, format!("{}\n", digest.to_uppercase())).unwrap();
    let verified_bare = verify_file_with_sidecar(&artifact).unwrap();
    assert_eq!(verified_bare.actual_sha256, digest);

    // Tamper with the artifact payload and ensure verification fails with ChecksumMismatch
    fs::write(&artifact, b"tampered-sqlite-snapshot-bytes!!").unwrap();
    let err = verify_file_with_sidecar(&artifact).unwrap_err();
    assert!(err.is_integrity_failure());
    assert!(matches!(err, HostBackupError::ChecksumMismatch { .. }));
}

#[test]
fn chunk_split_and_reassembly_verifies_sha256() {
    let tmp = TempTestDir::new("chunks");
    let src_file = tmp.path().join("aetherflow-backup-test.tar.gz");
    let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
    fs::write(&src_file, &payload).unwrap();

    let (_, expected_sha, _) = write_sha256_sidecar(&src_file).unwrap();
    let chunks = split_backup_into_chunks(&src_file, 3000).unwrap();
    assert_eq!(chunks.len(), 4);

    let reassembled = tmp.path().join("reassembled.tar.gz");
    let check = assemble_verified_chunks(&chunks, &reassembled, &expected_sha).unwrap();
    assert!(check.verified);
    assert_eq!(fs::read(&reassembled).unwrap(), payload);

    // Wrong expected checksum must reject and remove temporary file
    let bad_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    let bad_out = tmp.path().join("bad-reassembled.tar.gz");
    let err = assemble_verified_chunks(&chunks, &bad_out, bad_sha).unwrap_err();
    assert!(matches!(err, HostBackupError::ChecksumMismatch { .. }));
    assert!(!bad_out.exists());
}

#[test]
fn manifest_compatibility_checks_schema_semver_and_sqlite_user_version() {
    let mut manifest = BackupManifest::new("v4.0.0", "aetherflow_2026-10-31.sqlite").unwrap();
    manifest.entries.push(BackupManifestEntry {
        relative_path: "aetherflow_2026-10-31.sqlite".to_string(),
        logical_target_path: Some("/var/lib/aetherflow/aetherflow.sqlite".to_string()),
        kind: BackupTargetKind::SqliteSnapshot,
        sha256: "a".repeat(64),
        size_bytes: 4096,
        unix_mode: Some(0o600),
        unix_uid: None,
        unix_gid: None,
        required: true,
    });
    manifest.sqlite_snapshot = Some(SqliteSnapshotMetadata {
        snapshot_relative_path: "aetherflow_2026-10-31.sqlite".to_string(),
        capture_method: "vacuum_into".to_string(),
        sqlite_user_version: 12,
        journal_mode: "delete".to_string(),
        integrity_check: "ok".to_string(),
        size_bytes: 4096,
        sha256: "a".repeat(64),
    });

    // Compatible with same or newer v4.x host
    let report = manifest.check_compatibility("v4.1.0", Some(15)).unwrap();
    assert!(report.compatible);
    assert!(report.has_sqlite_snapshot);

    // Incompatible major version (v3.x or v5.x)
    let err_major = manifest.check_compatibility("v5.0.0", None).unwrap_err();
    assert!(matches!(
        err_major,
        HostBackupError::IncompatibleVersion { .. }
    ));

    // Incompatible downgrade (backup from 4.2.0 onto 4.0.0 host)
    manifest.app_version = "4.2.0".to_string();
    let err_downgrade = manifest.check_compatibility("4.0.0", None).unwrap_err();
    assert!(matches!(
        err_downgrade,
        HostBackupError::IncompatibleVersion { .. }
    ));
    manifest.app_version = "4.0.0".to_string();

    // Incompatible SQLite user_version (backup has v12, host supports up to v10)
    let err_uv = manifest.check_compatibility("4.0.0", Some(10)).unwrap_err();
    assert!(matches!(
        err_uv,
        HostBackupError::IncompatibleVersion { .. }
    ));

    // Unsupported manifest schema version (v99)
    manifest.schema_version = 99;
    let err_schema = manifest.check_compatibility("4.0.0", None).unwrap_err();
    assert!(matches!(
        err_schema,
        HostBackupError::IncompatibleManifest { found: 99, .. }
    ));
}

#[test]
fn restore_planning_rejects_traversal_rooted_paths_and_unsafe_overwrite() {
    let tmp = TempTestDir::new("restore-plan");
    let target_root = tmp.path().join("restore-stage");
    fs::create_dir_all(&target_root).unwrap();

    // 1. Relative path validation rejects traversal, leading slash, backslash, and drive letters
    for bad_path in [
        "../etc/passwd",
        "etc/../../shadow",
        "/etc/AetherFlow/config",
        "\\etc\\AetherFlow\\config",
        "C:\\Windows\\System32",
        "./etc/config",
        "etc/./config",
        "",
    ] {
        let err = validate_relative_backup_path(bad_path).unwrap_err();
        assert!(
            err.is_security_rejection(),
            "expected security rejection for {:?}",
            bad_path
        );
    }

    // 2. Build a valid manifest and verify non-destructive planning on an empty staging dir
    let mut manifest = BackupManifest::new("4.0.0", "aetherflow-backup.tar.gz").unwrap();
    manifest.entries.push(BackupManifestEntry {
        relative_path: "etc/AetherFlow/aetherflow.env".to_string(),
        logical_target_path: Some("/etc/aetherflow/aetherflow.env".to_string()),
        kind: BackupTargetKind::ConfigFile,
        sha256: "b".repeat(64),
        size_bytes: 128,
        unix_mode: Some(0o600),
        unix_uid: None,
        unix_gid: None,
        required: true,
    });

    let opts = RestorePreflightOptions::default();
    let plan = plan_restore_from_manifest(&manifest, &target_root, &opts).unwrap();
    assert!(plan.non_destructive_only);
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].action, PlannedRestoreAction::CreateNew);
    // Ensure target_root was not mutated
    assert!(!target_root.join("etc/AetherFlow/aetherflow.env").exists());

    // 3. Create an existing file at the destination and verify OverwritePolicy::RejectExisting fails closed
    let existing_dest = target_root.join("etc/AetherFlow/aetherflow.env");
    fs::create_dir_all(existing_dest.parent().unwrap()).unwrap();
    fs::write(&existing_dest, b"existing-live-config").unwrap();

    let overwrite_err = plan_restore_from_manifest(&manifest, &target_root, &opts).unwrap_err();
    assert!(matches!(
        overwrite_err,
        HostBackupError::UnsafeOverwriteRejected { .. }
    ));

    // 4. Verify AllowRegularFilesInStaging permits planning replacement in staging without mutating disk
    let staging_opts = RestorePreflightOptions {
        overwrite_policy: OverwritePolicy::AllowRegularFilesInStaging,
        ..Default::default()
    };
    let staging_plan = plan_restore_from_manifest(&manifest, &target_root, &staging_opts).unwrap();
    assert_eq!(
        staging_plan.items[0].action,
        PlannedRestoreAction::ReplaceExistingRegularFile
    );
    assert_eq!(
        fs::read(&existing_dest).unwrap(),
        b"existing-live-config",
        "planning must never modify existing files"
    );

    // 5. Verify execute_destructive_restore is explicitly unsupported
    let exec_err = execute_destructive_restore(&staging_plan).unwrap_err();
    assert!(matches!(
        exec_err,
        HostBackupError::DestructiveRestoreUnsupported { .. }
    ));
}

#[test]
fn tar_gz_preflight_rejects_symlinks_and_traversal_entries() {
    let tmp = TempTestDir::new("tar-security");
    let target_root = tmp.path().join("stage-out");
    fs::create_dir_all(&target_root).unwrap();

    let mut manifest = BackupManifest::new("4.0.0", "malicious.tar.gz").unwrap();
    manifest.entries.push(BackupManifestEntry {
        relative_path: "etc/AetherFlow/safe.conf".to_string(),
        logical_target_path: None,
        kind: BackupTargetKind::ConfigFile,
        sha256: "c".repeat(64),
        size_bytes: 4,
        unix_mode: None,
        unix_uid: None,
        unix_gid: None,
        required: true,
    });

    // Build a tar.gz containing a symlink entry
    let symlink_tar_path = tmp.path().join("malicious.tar.gz");
    {
        let f = File::create(&symlink_tar_path).unwrap();
        let gz = GzEncoder::new(f, Compression::fast());
        let mut builder = tar::Builder::new(gz);

        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_cksum();
        builder
            .append_link(&mut header, "etc/AetherFlow/evil_link", "/etc/shadow")
            .unwrap();
        let gz = builder.into_inner().unwrap();
        gz.finish().unwrap();
    }
    write_sha256_sidecar(&symlink_tar_path).unwrap();

    let err = preflight_tar_gz_archive(
        &symlink_tar_path,
        &manifest,
        &target_root,
        &RestorePreflightOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, HostBackupError::SymlinkRejected { .. }));
}

#[cfg(unix)]
#[test]
fn ancestor_symlinks_rejected_for_backup_dir_source_db_target_root_and_staged_paths() {
    use std::os::unix::fs::symlink;

    let tmp = TempTestDir::new("ancestor-symlinks");
    let real_dir = tmp.path().join("real");
    fs::create_dir_all(real_dir.join("sub")).unwrap();

    let live_db = real_dir.join("sub/aetherflow.sqlite");
    create_sample_wal_database(&live_db);

    let symlinked_parent = tmp.path().join("linked-parent");
    symlink(&real_dir, &symlinked_parent).unwrap();

    // 1. Source DB accessed through an ancestor symlink must be rejected
    let db_via_symlink_ancestor = symlinked_parent.join("sub/aetherflow.sqlite");
    let safe_dest = tmp.path().join("safe-backups/snap.sqlite");
    let err_src = snapshot_sqlite_database(
        &db_via_symlink_ancestor,
        &safe_dest,
        "snap.sqlite",
        &SnapshotOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err_src, HostBackupError::SymlinkRejected { .. }));

    // 2. backup_dir under an ancestor symlink must be rejected before creating directories/files
    let backup_via_symlink_ancestor = symlinked_parent.join("backups/nested");
    let err_dest = snapshot_sqlite_database(
        &live_db,
        &backup_via_symlink_ancestor.join("snap.sqlite"),
        "snap.sqlite",
        &SnapshotOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err_dest, HostBackupError::SymlinkRejected { .. }));

    // 3. target_root under an ancestor symlink must be rejected by restore planning
    let mut manifest = BackupManifest::new("4.0.0", "aetherflow-backup.tar.gz").unwrap();
    manifest.entries.push(BackupManifestEntry {
        relative_path: "etc/AetherFlow/cluster.conf".to_string(),
        logical_target_path: None,
        kind: BackupTargetKind::ConfigFile,
        sha256: "d".repeat(64),
        size_bytes: 16,
        unix_mode: Some(0o600),
        unix_uid: None,
        unix_gid: None,
        required: true,
    });

    let target_via_symlink_ancestor = symlinked_parent.join("restore-stage/inner");
    let err_target = plan_restore_from_manifest(
        &manifest,
        &target_via_symlink_ancestor,
        &RestorePreflightOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err_target,
        HostBackupError::SymlinkRejected { .. }
    ));

    // 4. reject_symlink_chain must reject when `root` itself has an ancestor symlink
    let err_chain = reject_symlink_chain(
        &symlinked_parent.join("sub"),
        &symlinked_parent.join("sub/aetherflow.sqlite"),
    )
    .unwrap_err();
    assert!(matches!(err_chain, HostBackupError::SymlinkRejected { .. }));
}

#[test]
fn restore_target_root_rejects_system_root_bypasses_and_relative_paths() {
    let mut manifest = BackupManifest::new("4.0.0", "aetherflow-backup.tar.gz").unwrap();
    manifest.entries.push(BackupManifestEntry {
        relative_path: "etc/AetherFlow/cluster.conf".to_string(),
        logical_target_path: None,
        kind: BackupTargetKind::ConfigFile,
        sha256: "e".repeat(64),
        size_bytes: 16,
        unix_mode: Some(0o600),
        unix_uid: None,
        unix_gid: None,
        required: true,
    });
    let opts = RestorePreflightOptions {
        overwrite_policy: OverwritePolicy::AllowRegularFilesInStaging,
        ..Default::default()
    };

    let canonical_plan = plan_restore_from_manifest(&manifest, Path::new("/"), &opts)
        .expect("canonical '/' target_root should be accepted for allowlisted AetherFlow paths");
    assert_eq!(
        canonical_plan.items[0].destination_path,
        PathBuf::from("/etc/AetherFlow/cluster.conf")
    );

    let mut unallowlisted_manifest =
        BackupManifest::new("4.0.0", "aetherflow-backup.tar.gz").unwrap();
    unallowlisted_manifest.entries.push(BackupManifestEntry {
        relative_path: "etc/passwd".to_string(),
        logical_target_path: None,
        kind: BackupTargetKind::ConfigFile,
        sha256: "e".repeat(64),
        size_bytes: 16,
        unix_mode: Some(0o600),
        unix_uid: None,
        unix_gid: None,
        required: true,
    });
    let unallowlisted_err =
        plan_restore_from_manifest(&unallowlisted_manifest, Path::new("/"), &opts).unwrap_err();
    assert!(unallowlisted_err.is_security_rejection());

    let direct_root_err = validate_trusted_sqlite_db_path(Path::new("/")).unwrap_err();
    assert!(direct_root_err.is_security_rejection());

    for forbidden_root in [
        "//",
        "/etc",
        "//etc",
        "/etc/",
        "//etc//",
        "/etc/AetherFlow",
        "/./etc",
        "/etc/.",
        "/var/tmp/../etc",
        "/var",
        "/var/lib",
        "/var/www",
        "/usr",
        "/usr/local",
        "/proc/self",
        "/sys/fs",
        "/dev/shm",
        "/tmp",
        "/opt",
        "etc",
        "./etc",
        ".",
        "..",
        "relative/staging/root",
    ] {
        let res = plan_restore_from_manifest(&manifest, Path::new(forbidden_root), &opts);
        let err = res.expect_err(&format!(
            "expected target_root {:?} to be rejected",
            forbidden_root
        ));
        assert!(
            err.is_security_rejection(),
            "expected security rejection for target_root {:?}, got {:?}",
            forbidden_root,
            err
        );
    }
}

#[cfg(unix)]
#[test]
fn backup_dirs_snapshots_archives_manifests_sidecars_and_chunks_enforce_private_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempTestDir::new("perms");
    let host_root = tmp.path().join("host");
    let live_db = host_root.join("var/lib/aetherflow/aetherflow.sqlite");
    create_sample_wal_database(&live_db);

    let etc_af = host_root.join("etc/AetherFlow");
    fs::create_dir_all(&etc_af).unwrap();
    fs::write(etc_af.join("cluster.conf"), b"cluster_mode=xyz\n").unwrap();

    let mut cfg = HostBackupConfig::for_isolated_root(&host_root, "v4.0.0");
    cfg.chunk_size_bytes = Some(256);

    // 1. Archive backup bundle permissions
    let archive_receipt = create_host_archive_backup(&cfg, Some("2026-10-31-130000")).unwrap();
    let dir_mode = fs::symlink_metadata(&cfg.backup_dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "backup_dir must be 0700");

    for secret_file in [
        &archive_receipt.primary_artifact_path,
        &archive_receipt.primary_sidecar_path,
        &archive_receipt.manifest_path,
        &archive_receipt.manifest_sidecar_path,
    ] {
        let mode = fs::symlink_metadata(secret_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode,
            0o600,
            "expected 0600 permissions on {}",
            secret_file.display()
        );
    }
    for chunk in &archive_receipt.chunk_paths {
        let mode = fs::symlink_metadata(chunk).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode,
            0o600,
            "expected 0600 permissions on chunk {}",
            chunk.display()
        );
    }

    // 2. Standalone SQLite snapshot permissions (both VacuumInto and OnlineBackupApi)
    for (slug, method) in [
        ("vac", SnapshotMethod::VacuumInto),
        ("online", SnapshotMethod::OnlineBackupApi),
    ] {
        let mut snap_cfg = cfg.clone();
        snap_cfg.snapshot_options.method = method;
        let snap_receipt = create_sqlite_snapshot_backup(&snap_cfg, Some(slug)).unwrap();
        let snap_mode = fs::symlink_metadata(&snap_receipt.primary_artifact_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            snap_mode, 0o600,
            "expected 0600 on SQLite snapshot ({})",
            slug
        );
    }
}

#[test]
fn manifest_validate_and_verify_backup_artifact_detect_metadata_archive_and_chunk_tampering() {
    let tmp = TempTestDir::new("manifest-verify");
    let host_root = tmp.path().join("host");
    let live_db = host_root.join("var/lib/aetherflow/aetherflow.sqlite");
    create_sample_wal_database(&live_db);

    let etc_af = host_root.join("etc/AetherFlow");
    fs::create_dir_all(&etc_af).unwrap();
    fs::write(etc_af.join("cluster.conf"), b"node_role=primary\n").unwrap();

    let mut cfg = HostBackupConfig::for_isolated_root(&host_root, "v4.0.0");
    cfg.chunk_size_bytes = Some(512);

    let receipt = create_host_archive_backup(&cfg, Some("2026-10-31-140000")).unwrap();
    let archive_filename = receipt
        .primary_artifact_path
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // 1.BackupManifest::validate must reject sqlite_snapshot mismatch against entries
    let mut bad_manifest = receipt.manifest.clone();
    bad_manifest.sqlite_snapshot.as_mut().unwrap().sha256 = "f".repeat(64);
    assert!(matches!(
        bad_manifest.validate().unwrap_err(),
        HostBackupError::ChecksumMismatch { .. }
    ));

    let mut bad_size_manifest = receipt.manifest.clone();
    bad_size_manifest
        .sqlite_snapshot
        .as_mut()
        .unwrap()
        .size_bytes += 10;
    assert!(matches!(
        bad_size_manifest.validate().unwrap_err(),
        HostBackupError::InvalidManifest(_)
    ));

    let mut bad_kind_manifest = receipt.manifest.clone();
    for entry in &mut bad_kind_manifest.entries {
        if entry.kind == BackupTargetKind::SqliteSnapshot {
            entry.kind = BackupTargetKind::ConfigFile;
        }
    }
    assert!(matches!(
        bad_kind_manifest.validate().unwrap_err(),
        HostBackupError::InvalidManifest(_)
    ));

    let mut orphan_snap_manifest = receipt.manifest.clone();
    orphan_snap_manifest
        .sqlite_snapshot
        .as_mut()
        .unwrap()
        .snapshot_relative_path = "var/lib/aetherflow/other.sqlite".to_string();
    assert!(matches!(
        orphan_snap_manifest.validate().unwrap_err(),
        HostBackupError::InvalidManifest(_)
    ));

    // 2. Tampering with a chunk payload must cause verify_backup_artifact to fail
    let first_chunk = &receipt.chunk_paths[0];
    let orig_chunk_bytes = fs::read(first_chunk).unwrap();
    let mut tampered_chunk = orig_chunk_bytes.clone();
    tampered_chunk[0] ^= 0xFF;
    fs::write(first_chunk, &tampered_chunk).unwrap();

    let chunk_err = verify_backup_artifact(&cfg.backup_dir, &archive_filename).unwrap_err();
    assert!(matches!(
        chunk_err,
        HostBackupError::ChecksumMismatch { .. }
    ));

    // Restore valid chunk bytes, then remove the last chunk and verify count mismatch is caught
    fs::write(first_chunk, &orig_chunk_bytes).unwrap();
    verify_backup_artifact(&cfg.backup_dir, &archive_filename).unwrap();

    let last_chunk = receipt.chunk_paths.last().unwrap().clone();
    let last_chunk_bytes = fs::read(&last_chunk).unwrap();
    fs::remove_file(&last_chunk).unwrap();
    let missing_chunk_err = verify_backup_artifact(&cfg.backup_dir, &archive_filename).unwrap_err();
    assert!(matches!(
        missing_chunk_err,
        HostBackupError::ChunkError { .. }
    ));
    fs::write(&last_chunk, &last_chunk_bytes).unwrap();

    // 3. Tampering with a manifest entry SHA-256 (even if manifest.json.sha256 is re-signed)
    // must be caught by verify_backup_artifact inspecting the tar.gz members
    let mut tampered_manifest = receipt.manifest.clone();
    for entry in &mut tampered_manifest.entries {
        if entry.kind == BackupTargetKind::ConfigDirectoryEntry {
            entry.sha256 = "0".repeat(64);
        }
    }
    tampered_manifest
        .save_atomic(&receipt.manifest_path)
        .unwrap();
    let archive_member_err =
        verify_backup_artifact(&cfg.backup_dir, &archive_filename).unwrap_err();
    assert!(matches!(
        archive_member_err,
        HostBackupError::ChecksumMismatch { .. }
    ));
}
