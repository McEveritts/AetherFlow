use super::*;

fn merged_usr_aliases(root: &std::path::Path) {
    for alias in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
        let real_dir = root.join("usr").join(alias);
        std::fs::create_dir_all(&real_dir).unwrap();
        std::os::unix::fs::symlink(format!("usr/{alias}"), root.join(alias)).unwrap();
    }
}

fn sonarr_runtime_snap_dirs_in(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for ent in rd.flatten() {
            if ent
                .file_name()
                .to_string_lossy()
                .starts_with(".af-rt-snap-sonarr-")
            {
                found.push(ent.path());
            }
        }
    }
    found.sort();
    found
}

#[test]
fn test_wave23_large_sparse_mutable_database_restored_on_mutation_and_deletion() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-w23-sparse-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    let sonarr_db_dir = temp_dir.join("var/lib/sonarr");
    std::fs::create_dir_all(&sonarr_db_dir).unwrap();
    let db_file = sonarr_db_dir.join("sonarr.db");

    let file_len: u64 = 268_435_457; // 256 MiB + 1
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::File::create(&db_file).unwrap();
        f.write_all(b"OLD_DB01").unwrap();
        f.seek(SeekFrom::Start(file_len - 8)).unwrap();
        f.write_all(b"TRAIL001").unwrap();
        f.set_len(file_len).unwrap();
    }

    // Test part (a): Mutation
    {
        let mut snap = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false).unwrap();
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .open(&db_file)
                .unwrap();
            f.write_all(b"NEW_DB02").unwrap();
            f.seek(SeekFrom::Start(file_len - 8)).unwrap();
            f.write_all(b"TRAILNEW").unwrap();
        }
        assert_eq!(&std::fs::read(&db_file).unwrap()[..8], b"NEW_DB02");

        snap.restore().expect("restore must succeed");

        let restored_meta = std::fs::metadata(&db_file).unwrap();
        assert_eq!(restored_meta.len(), file_len);
        let mut f = std::fs::File::open(&db_file).unwrap();
        let mut head = [0u8; 8];
        use std::io::{Read, Seek, SeekFrom};
        f.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"OLD_DB01");
        f.seek(SeekFrom::Start(file_len - 8)).unwrap();
        let mut tail = [0u8; 8];
        f.read_exact(&mut tail).unwrap();
        assert_eq!(&tail, b"TRAIL001");
    }

    // Test part (b): Deletion
    {
        let mut snap = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false).unwrap();
        std::fs::remove_file(&db_file).unwrap();
        assert!(!db_file.exists());

        snap.restore().expect("restore must succeed");

        assert!(db_file.exists(), "Deleted sonarr.db must be restored");
        let restored_meta = std::fs::metadata(&db_file).unwrap();
        assert_eq!(restored_meta.len(), file_len);
        let mut f = std::fs::File::open(&db_file).unwrap();
        let mut head = [0u8; 8];
        use std::io::{Read, Seek, SeekFrom};
        f.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"OLD_DB01");
        f.seek(SeekFrom::Start(file_len - 8)).unwrap();
        let mut tail = [0u8; 8];
        f.read_exact(&mut tail).unwrap();
        assert_eq!(&tail, b"TRAIL001");
    }

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_wave23_runtime_restore_failure_never_rewinds_embedded_receipt() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-w23-receipt-gate-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    let opt_sonarr = temp_dir.join("opt/sonarr");
    let var_lib_sonarr = temp_dir.join("var/lib/sonarr");
    std::fs::create_dir_all(&opt_sonarr).unwrap();
    std::fs::create_dir_all(&var_lib_sonarr).unwrap();

    let receipt_file = opt_sonarr.join(".af-version");
    let bin_file = opt_sonarr.join("Sonarr");
    std::fs::write(&receipt_file, b"1.0.0\n").unwrap();
    std::fs::write(&bin_file, b"old").unwrap();

    let mut rt = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false).unwrap();

    // Mutate receipt to 2.0.0 and binary to "new"
    std::fs::write(&receipt_file, b"2.0.0\n").unwrap();
    std::fs::write(&bin_file, b"new").unwrap();

    // Replace var/lib with a regular file blocker to cause Phase 1 preflight failure
    let var_dir = temp_dir.join("var");
    let var_lib = var_dir.join("lib");
    std::fs::remove_dir_all(&var_lib).unwrap();
    std::fs::write(&var_lib, b"blocking regular file").unwrap();

    // Direct rt.restore() must fail
    let res = rt.restore();
    assert!(
        res.is_err(),
        "rt.restore must fail when ancestor is blocked"
    );

    // .af-version MUST still be "2.0.0\n" (never rewound to 1.0.0!)
    let current_receipt = std::fs::read_to_string(&receipt_file).unwrap();
    assert_eq!(
        current_receipt, "2.0.0\n",
        "Receipt must NOT be rewound when runtime restore fails!"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_wave24_merged_usr_catalog_capture_and_restore() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-w24-merged-usr-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    merged_usr_aliases(&temp_dir);
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let packages_json = manifest_dir.join("../../../config/packages.json");
    let raw = std::fs::read_to_string(&packages_json)
        .unwrap_or_else(|e| panic!("read {}: {e}", packages_json.display()));
    let catalog: Vec<serde_json::Value> = serde_json::from_str(&raw).unwrap();
    let names: Vec<String> = catalog
        .iter()
        .filter_map(|pkg| {
            pkg.get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
        })
        .collect();
    assert!(
        names.len() >= 70,
        "expected the full catalog, found {}",
        names.len()
    );

    let mut failures = Vec::new();
    for name in &names {
        if let Err(err) = PackageRuntimeSnapshot::capture(name, &[], &env_cfg, false) {
            failures.push(format!("{name}: {err}"));
        }
    }
    assert!(
        failures.is_empty(),
        "merged-/usr capture failures ({}): {failures:?}",
        failures.len()
    );

    let unit_dir = temp_dir.join("usr/lib/systemd/system");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let unit = unit_dir.join("sonarr.service");
    std::fs::write(&unit, b"OLD_UNIT").unwrap();
    let opt_bin = temp_dir.join("opt/sonarr/Sonarr");
    std::fs::create_dir_all(opt_bin.parent().unwrap()).unwrap();
    std::fs::write(&opt_bin, b"OLD_BIN").unwrap();

    let mut snap =
        PackageRuntimeSnapshot::capture("sonarr", &["sonarr.service".into()], &env_cfg, false)
            .expect("sonarr capture on merged-/usr");
    let lib_prefix = temp_dir.join("lib");
    for entry in &snap.entries {
        let target = match entry {
            RuntimeSnapshotEntry::Absent { target_path, .. }
            | RuntimeSnapshotEntry::File { target_path, .. }
            | RuntimeSnapshotEntry::Symlink { target_path, .. }
            | RuntimeSnapshotEntry::Directory { target_path, .. } => target_path,
        };
        assert!(
            !target.starts_with(&lib_prefix),
            "merged-/usr target was not rewritten onto /usr: {}",
            target.display()
        );
    }
    std::fs::write(&unit, b"NEW_UNIT").unwrap();
    std::fs::write(&opt_bin, b"NEW_BIN").unwrap();
    snap.restore().expect("merged-/usr restore");
    assert_eq!(std::fs::read(&unit).unwrap(), b"OLD_UNIT");
    assert_eq!(std::fs::read(&opt_bin).unwrap(), b"OLD_BIN");

    let untrusted = temp_dir.join("untrusted-opt");
    std::fs::create_dir_all(untrusted.join("usr/opt")).unwrap();
    std::os::unix::fs::symlink("usr/opt", untrusted.join("opt")).unwrap();
    let mut bad_env = crate::PackageExecutionEnv::default();
    bad_env.fs_root = Some(untrusted);
    let bad = PackageRuntimeSnapshot::capture("sonarr", &[], &bad_env, false);
    assert!(
        bad.unwrap_err().contains("is a symlink"),
        "non-merged-usr symlinks must still fail closed"
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_wave24_unreadable_database_never_yields_partial_snapshot() {
    let temp_dir = std::env::temp_dir().join(format!("af-test-w24-perm-{}", uuid::Uuid::new_v4()));
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());
    let db_dir = temp_dir.join("var/lib/sonarr");
    std::fs::create_dir_all(&db_dir).unwrap();
    let protected = db_dir.join("protected.db");
    std::fs::write(&protected, b"SECRETDB").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o000)).unwrap();

    let euid = unsafe { libc::geteuid() };
    for ignore in [true, false] {
        let captured = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, ignore);
        if euid != 0 {
            let err = captured.expect_err("unreadable database must fail capture");
            assert!(
                err.to_ascii_lowercase().contains("permission"),
                "ignore={ignore} error should be permission denied, got {err}"
            );
            let meta = std::fs::symlink_metadata(&protected)
                .expect("unreadable database must remain on disk");
            assert!(meta.is_file());
            assert_eq!(meta.len(), b"SECRETDB".len() as u64);
            std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(std::fs::read(&protected).unwrap(), b"SECRETDB");
            std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o000)).unwrap();
        } else {
            let mut snap = captured.expect("root can read mode 000");
            std::fs::remove_file(&protected).unwrap();
            snap.restore().expect("root restore keeps the database");
            assert_eq!(std::fs::read(&protected).unwrap(), b"SECRETDB");
            std::fs::write(&protected, b"SECRETDB").unwrap();
            std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
    }
    let _ = std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o644));
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_wave25_capture_failure_drops_orphan_backup_root() {
    let temp_dir =
        std::env::temp_dir().join(format!("af-test-w25-orphan-{}", uuid::Uuid::new_v4()));
    let snap_recovery = temp_dir.join("var/backups/aetherflow-recovery");
    let snap_staging = temp_dir.join("snap-tmp");
    std::fs::create_dir_all(&snap_staging).unwrap();
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(temp_dir.clone());
    env_cfg.temp_dir = snap_staging.clone();
    env_cfg.recovery_root = Some(snap_recovery.clone());
    let opt = temp_dir.join("opt/sonarr");
    let ro_sub = opt.join("ro-bin");
    let etc = temp_dir.join("etc/sonarr");
    std::fs::create_dir_all(&ro_sub).unwrap();
    std::fs::create_dir_all(&etc).unwrap();
    let readable = opt.join("readable.db");
    let ro_nested = ro_sub.join("helper.bin");
    let unreadable = etc.join("unreadable.db");
    {
        let file = std::fs::File::create(&readable).unwrap();
        file.set_len(1024 * 1024).unwrap();
    }
    std::fs::write(&ro_nested, b"RO_HELPER").unwrap();
    std::fs::write(&unreadable, b"SECRETDB").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&ro_sub, std::fs::Permissions::from_mode(0o500)).unwrap();
    let etc_parent = temp_dir.join("etc");
    let etc_real = temp_dir.join("etc-real");
    std::fs::rename(&etc_parent, &etc_real).unwrap();
    std::os::unix::fs::symlink(&etc_real, &etc_parent).unwrap();
    let err = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect_err("symlink ancestor must fail capture even as root");
    assert!(
        err.to_ascii_lowercase().contains("symlink"),
        "unexpected capture failure: {err}"
    );
    assert!(
        err.contains("/etc"),
        "failure must follow capture of /opt/sonarr: {err}"
    );
    let after = sonarr_runtime_snap_dirs_in(&snap_recovery);
    assert!(
        after.is_empty(),
        "capture failure left orphaned snapshot directories: {after:?}"
    );
    assert!(
        sonarr_runtime_snap_dirs_in(&snap_staging).is_empty(),
        "capture must not place snapshots under disposable temp_dir"
    );

    std::fs::remove_file(&etc_parent).unwrap();
    std::fs::rename(&etc_real, &etc_parent).unwrap();
    let mut snap = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect("readable tree captures");
    let preserved = snap.backup_root.clone();
    assert!(preserved.is_dir(), "backup_root must exist before restore");
    assert!(
        preserved.starts_with(&snap_recovery),
        "capture must honor env_cfg.recovery_root ({}) -> got {}",
        snap_recovery.display(),
        preserved.display()
    );
    std::fs::set_permissions(&ro_sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    let opt_parent = temp_dir.join("opt");
    std::fs::remove_dir_all(&opt).unwrap();
    std::fs::remove_dir_all(&opt_parent).unwrap();
    std::fs::write(&opt_parent, b"not-a-directory").unwrap();
    let restore_err = snap
        .restore()
        .expect_err("non-directory ancestor must fail restore");
    assert!(
        snap.preserve_on_drop,
        "incomplete restore must preserve backup_root, err={restore_err}"
    );
    drop(snap);
    assert!(
        preserved.is_dir(),
        "preserve_on_drop must keep {} after Drop",
        preserved.display()
    );
    force_remove_backup_tree(&preserved);
    let _ = std::fs::remove_file(&opt_parent);
    let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644));
    force_remove_backup_tree(&temp_dir);
}

#[cfg(unix)]
#[test]
fn test_durable_recovery_storage_privileged_policy_validation() {
    use std::os::unix::fs::PermissionsExt;

    let current_uid = unsafe { libc::geteuid() };
    let base = std::env::temp_dir().join(format!(
        "af-durable-recovery-policy-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let fixture = base.join("fixture");
    std::fs::create_dir_all(&fixture).unwrap();
    let staging = base.join("disposable-staging");
    std::fs::create_dir_all(&staging).unwrap();

    let priv_policy = RecoveryStoragePolicy {
        privileged: true,
        expected_uid: current_uid,
    };

    // 1. Isolated fixture with default recovery_root creates private 0700 dirs under
    //    <fixture>/var/backups/aetherflow-recovery and leaves disposable temp_dir untouched.
    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = Some(fixture.clone());
    env_cfg.temp_dir = staging.clone();
    env_cfg.recovery_root = None;
    let created = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-policy1",
        &env_cfg,
        priv_policy,
        None,
    )
    .expect("isolated fixture privileged recovery root should succeed");
    let expected_recovery_root = fixture.join("var/backups/aetherflow-recovery");
    assert_eq!(created.parent(), Some(expected_recovery_root.as_path()));
    assert_eq!(
        std::fs::symlink_metadata(&expected_recovery_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o700
    );
    assert_eq!(
        std::fs::symlink_metadata(&created)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o700
    );
    assert_eq!(
        std::fs::read_dir(&staging).unwrap().count(),
        0,
        "disposable temp_dir must stay untouched"
    );

    // 2. Reject ephemeral tmp/run roots, protected roots, relative paths, and parent traversal.
    for bad_root in [
        fixture.join("tmp/af-snap"),
        fixture.join("var/tmp/af-snap"),
        fixture.join("var/tmp/aetherflow-scratch"),
        fixture.join("dev/shm/af-snap"),
        fixture.join("run/af-snap"),
        fixture.join("var/run/af-snap"),
        fixture.join("var/backups"),
        fixture.join("var"),
        fixture.join("var/backups/../tmp/af-snap"),
        PathBuf::from("relative/recovery"),
    ] {
        let mut bad_env = env_cfg.clone();
        bad_env.recovery_root = Some(bad_root.clone());
        let err = prepare_runtime_snapshot_backup_root_with_policy(
            ".af-rt-snap-sonarr-bad",
            &bad_env,
            priv_policy,
            None,
        )
        .expect_err(&format!("expected rejection for {}", bad_root.display()));
        assert!(!err.is_empty());
    }

    // 3. Real-host privileged policy rejects ephemeral /tmp, /var/tmp, /var/backups and never
    //    falls back to temp_dir when default /var/backups/aetherflow-recovery fails.
    let real_root_policy = RecoveryStoragePolicy {
        privileged: true,
        expected_uid: 0,
    };
    for bad_host_root in [
        "/tmp/af-priv-snap",
        "/var/tmp/af-priv-snap",
        "/var/tmp/aetherflow-scratch",
        "/dev/shm/af-priv-snap",
        "/run/af-priv-snap",
        "/var/backups",
    ] {
        let mut host_env = crate::PackageExecutionEnv::default();
        host_env.fs_root = None;
        host_env.temp_dir = staging.clone();
        host_env.recovery_root = Some(PathBuf::from(bad_host_root));
        let err = prepare_runtime_snapshot_backup_root_with_policy(
            ".af-rt-snap-sonarr-hostbad",
            &host_env,
            real_root_policy,
            None,
        )
        .expect_err(&format!("expected host rejection for {bad_host_root}"));
        assert!(
            err.contains("persistent storage") || err.contains("protected directory"),
            "unexpected host rejection for {bad_host_root}: {err}"
        );
    }
    if current_uid != 0 {
        let mut host_default_env = crate::PackageExecutionEnv::default();
        host_default_env.fs_root = None;
        host_default_env.temp_dir = staging.clone();
        host_default_env.recovery_root = None;
        let err = prepare_runtime_snapshot_backup_root_with_policy(
            ".af-rt-snap-sonarr-nofallback",
            &host_default_env,
            real_root_policy,
            None,
        )
        .expect_err("privileged real-host mode must fail closed without falling back to temp_dir");
        assert!(!err.is_empty());
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "privileged real-host failure must not create fallback snapshots in temp_dir"
        );
    }

    // 4. Reject insecure recovery root permissions (0o755 / 0o777) and wrong expected_uid.
    std::fs::set_permissions(
        &expected_recovery_root,
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let mode_err = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-mode",
        &env_cfg,
        priv_policy,
        None,
    )
    .expect_err("0o755 recovery root must be rejected");
    assert!(
        mode_err.contains("0o700"),
        "unexpected mode error: {mode_err}"
    );
    std::fs::set_permissions(
        &expected_recovery_root,
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();

    let uid_err = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-uid",
        &env_cfg,
        RecoveryStoragePolicy {
            privileged: true,
            expected_uid: current_uid.saturating_add(1),
        },
        None,
    )
    .expect_err("wrong owner uid must be rejected");
    assert!(
        uid_err.contains("owned by uid"),
        "unexpected uid error: {uid_err}"
    );

    // 5. Reject group-writable ancestor under privileged policy.
    let var_backups = fixture.join("var/backups");
    std::fs::set_permissions(&var_backups, std::fs::Permissions::from_mode(0o775)).unwrap();
    let ancestor_err = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-ancestor",
        &env_cfg,
        priv_policy,
        None,
    )
    .expect_err("group-writable ancestor must be rejected under privileged policy");
    assert!(
        ancestor_err.contains("unsafe writable permissions"),
        "unexpected ancestor error: {ancestor_err}"
    );
    std::fs::set_permissions(&var_backups, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 6. Reject symlinked recovery leaf and symlinked ancestor.
    let decoy = base.join("decoy");
    std::fs::create_dir_all(&decoy).unwrap();
    std::fs::set_permissions(&decoy, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_dir_all(&expected_recovery_root).unwrap();
    std::os::unix::fs::symlink(&decoy, &expected_recovery_root).unwrap();
    let sym_leaf_err = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-symleaf",
        &env_cfg,
        priv_policy,
        None,
    )
    .expect_err("symlinked recovery root must be rejected");
    assert!(
        sym_leaf_err.to_ascii_lowercase().contains("symlink"),
        "unexpected symlink leaf error: {sym_leaf_err}"
    );

    std::fs::remove_file(&expected_recovery_root).unwrap();
    std::fs::remove_dir(&var_backups).unwrap();
    std::os::unix::fs::symlink(&decoy, &var_backups).unwrap();
    let sym_anc_err = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-symanc",
        &env_cfg,
        priv_policy,
        None,
    )
    .expect_err("symlinked recovery ancestor must be rejected");
    assert!(
        sym_anc_err.to_ascii_lowercase().contains("symlink"),
        "unexpected symlink ancestor error: {sym_anc_err}"
    );

    force_remove_backup_tree(&base);
}

#[cfg(unix)]
#[test]
fn test_durable_recovery_storage_unprivileged_api_fallback_prefers_data_dir() {
    use std::os::unix::fs::PermissionsExt;

    let current_uid = unsafe { libc::geteuid() };
    let unpriv_policy = RecoveryStoragePolicy {
        privileged: false,
        expected_uid: current_uid,
    };

    // Place synthetic DATA_DIR beside test binary (non-ephemeral persistent path) to exercise Mode 4.
    let target_dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("af-unpriv-dd-{}", uuid::Uuid::new_v4()));
    let data_dir = target_dir.join("data");
    let fallback_tmp =
        std::env::temp_dir().join(format!("af-unpriv-fallback-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(&fallback_tmp).unwrap();

    let mut env_cfg = crate::PackageExecutionEnv::default();
    env_cfg.fs_root = None;
    env_cfg.recovery_root = None;
    env_cfg.temp_dir = fallback_tmp.clone();

    let persistent_snap = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-unpriv1",
        &env_cfg,
        unpriv_policy,
        Some(&data_dir),
    )
    .expect("unprivileged Mode 4 should prefer persistent DATA_DIR/recovery");
    assert_eq!(
        persistent_snap.parent(),
        Some(data_dir.join("recovery").as_path())
    );
    assert_eq!(
        std::fs::symlink_metadata(data_dir.join("recovery"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::symlink_metadata(&persistent_snap)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // Without DATA_DIR, unprivileged API fallback still succeeds with private 0o700 dir in temp_dir.
    let fallback_snap = prepare_runtime_snapshot_backup_root_with_policy(
        ".af-rt-snap-sonarr-unpriv2",
        &env_cfg,
        unpriv_policy,
        None,
    )
    .expect("unprivileged Mode 4 without DATA_DIR should fall back to temp_dir");
    assert_eq!(fallback_snap.parent(), Some(fallback_tmp.as_path()));
    assert_eq!(
        std::fs::symlink_metadata(&fallback_snap)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    force_remove_backup_tree(&target_dir);
    force_remove_backup_tree(&fallback_tmp);
}

#[cfg(unix)]
#[test]
fn test_runtime_snapshot_ordinary_cleanup_and_incomplete_rollback_preservation() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "af-durable-cleanup-preserve-{}",
        uuid::Uuid::new_v4()
    ));
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let live_dir = root.join("var/lib/sonarr");
    std::fs::create_dir_all(&live_dir).unwrap();
    let config = live_dir.join("config.xml");
    std::fs::write(&config, b"<Config>v1</Config>").unwrap();

    // 1. Ordinary capture + drop cleans up the snapshot directory.
    let snap_clean = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect("capture in isolated root should succeed");
    let clean_backup = snap_clean.backup_root.clone();
    let expected_recovery_root = root.join("var/backups/aetherflow-recovery");
    assert_eq!(
        clean_backup.parent(),
        Some(expected_recovery_root.as_path())
    );
    assert_eq!(
        std::fs::symlink_metadata(&expected_recovery_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::symlink_metadata(&clean_backup)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(
        !root.join("tmp").exists() || sonarr_runtime_snap_dirs_in(&root.join("tmp")).is_empty(),
        "isolated capture must never place snapshots under tmp"
    );
    drop(snap_clean);
    assert!(
        !clean_backup.exists(),
        "ordinary drop must remove snapshot backup directory"
    );

    // 2. Capture + mutate + restore restores live data and cleans up snapshot on drop.
    let mut snap_restore = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect("second capture should succeed");
    let restore_backup = snap_restore.backup_root.clone();
    std::fs::write(&config, b"<Config>v2-broken</Config>").unwrap();
    snap_restore.restore().expect("restore should succeed");
    assert_eq!(std::fs::read(&config).unwrap(), b"<Config>v1</Config>");
    drop(snap_restore);
    assert!(
        !restore_backup.exists(),
        "clean restore drop must remove snapshot backup directory"
    );

    // 3. Preserved snapshot (e.g. quiesce failure / incomplete rollback) stays intact on drop.
    let mut snap_preserve = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect("third capture should succeed");
    let preserved_backup = snap_preserve.backup_root.clone();
    snap_preserve.preserve_on_drop = true;
    drop(snap_preserve);
    assert!(
        preserved_backup.is_dir(),
        "preserve_on_drop must keep backup under persistent recovery root"
    );
    assert_eq!(
        preserved_backup.parent(),
        Some(expected_recovery_root.as_path())
    );

    force_remove_backup_tree(&root);
}

#[test]
fn test_apply_legacy_package_environment_sets_persistent_recovery_root_distinct_from_scratch() {
    if run_in_isolated_subprocess(
        "package_lifecycle::version_verification_tests::runtime_snapshots::test_apply_legacy_package_environment_sets_persistent_recovery_root_distinct_from_scratch",
        "AF_LEGACY_ENV_RECOVERY_ROOT_TEST_CHILD",
    ) {
        return;
    }
    let mut env_vars = ScopedEnvVars::new();
    env_vars.remove("AETHERFLOW_FS_ROOT");
    env_vars.remove("AETHERFLOW_INSTALL_ROOT");
    env_vars.remove("AETHERFLOW_RECOVERY_ROOT");
    env_vars.remove("AF_RECOVERY_ROOT");

    let req = crate::PackageRunnerRequest {
        action: "update".to_string(),
        package_id: "n8n".to_string(),
        script_name: "installpackage-n8n".to_string(),
        app_port: 5678,
        secondary_port: 0,
        delete_data: false,
        expected_target_version: Some("1.90.0".to_string()),
        achieved_version: None,
        lifecycle_job_id: "job-env-check".to_string(),
        ..Default::default()
    };

    let mut host_cmd = tokio::process::Command::new("/bin/true");
    crate::package_executor::apply_legacy_package_environment(&mut host_cmd, &req);
    let host_envs: std::collections::HashMap<_, _> = host_cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| (k.to_os_string(), v.map(|val| val.to_os_string())))
        .collect();
    assert_eq!(
        host_envs.get(std::ffi::OsStr::new("AF_RECOVERY_ROOT")),
        Some(&Some(std::ffi::OsString::from(
            crate::package_executor::DEFAULT_PRIVILEGED_RECOVERY_ROOT
        )))
    );
    assert_eq!(
        host_envs.get(std::ffi::OsStr::new("AF_TRANSACTION_ROOT")),
        Some(&Some(std::ffi::OsString::from(
            crate::package_executor::DEFAULT_PRIVILEGED_RECOVERY_ROOT
        )))
    );
    assert_eq!(
        host_envs.get(std::ffi::OsStr::new("AF_JOB_SCRATCH_ROOT")),
        Some(&Some(std::ffi::OsString::from(
            "/var/tmp/aetherflow-scratch"
        )))
    );
    assert_eq!(
        host_envs.get(std::ffi::OsStr::new("AF_FIXTURE_ROOT")),
        Some(&None),
        "real host runner must strip ambient AF_FIXTURE_ROOT"
    );
    assert_eq!(
        host_envs.get(std::ffi::OsStr::new("TEST_ROOT")),
        Some(&None),
        "real host runner must strip ambient TEST_ROOT"
    );

    let fixture_root = std::env::temp_dir().join("af-legacy-env-fixture");
    env_vars.set("AETHERFLOW_FS_ROOT", &fixture_root);
    let mut iso_cmd = tokio::process::Command::new("/bin/true");
    crate::package_executor::apply_legacy_package_environment(&mut iso_cmd, &req);
    let iso_envs: std::collections::HashMap<_, _> = iso_cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| (k.to_os_string(), v.map(|val| val.to_os_string())))
        .collect();
    let expected_iso = fixture_root
        .join("var/backups/aetherflow-recovery")
        .into_os_string();
    assert_eq!(
        iso_envs.get(std::ffi::OsStr::new("AF_RECOVERY_ROOT")),
        Some(&Some(expected_iso.clone()))
    );
    assert_eq!(
        iso_envs.get(std::ffi::OsStr::new("AF_TRANSACTION_ROOT")),
        Some(&Some(expected_iso))
    );
}

#[cfg(unix)]
#[test]
fn test_state_restore_restore_refuses_symlink_where_directory_expected() {
    use std::os::unix::fs::PermissionsExt;

    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-symdir-{}", uuid::Uuid::new_v4()));
    let victim = root.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let victim_sentinel = victim.join("precious.txt");
    std::fs::write(&victim_sentinel, b"DO_NOT_TOUCH").unwrap();

    // Case 1: Parent directory of a snapshotted file is swapped for a symlink before restore.
    let host1 = root.join("host1");
    let env1 = crate::PackageExecutionEnv::isolated(&host1);
    let unit_dir = host1.join("etc/systemd/system");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let unit_file = unit_dir.join("pufferpanel.service");
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/sbin/pufferpanel\n").unwrap();

    let mut snap1 = PackageRuntimeSnapshot::capture(
        "pufferpanel",
        &["pufferpanel.service".into()],
        &env1,
        false,
    )
    .expect("capture file in host1");

    std::fs::remove_dir_all(&unit_dir).unwrap();
    std::os::unix::fs::symlink(&victim, &unit_dir).unwrap();

    let err1 = snap1
        .restore()
        .expect_err("restore must refuse symlinked parent directory");
    assert!(
        err1.to_ascii_lowercase().contains("symlink"),
        "expected symlink refusal error, got: {err1}"
    );
    assert!(snap1.preserve_on_drop);
    assert_eq!(std::fs::read(&victim_sentinel).unwrap(), b"DO_NOT_TOUCH");
    assert!(!victim.join("pufferpanel.service").exists());
    snap1.preserve_on_drop = false;
    drop(snap1);

    // Case 2: Absent directory target has a symlink planted before restore.
    let host2 = root.join("host2");
    let env2 = crate::PackageExecutionEnv::isolated(&host2);
    let mut snap2 = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env2, false)
        .expect("capture absent pufferpanel in host2");
    let data_parent = host2.join("var/lib");
    std::fs::create_dir_all(&data_parent).unwrap();
    let planted_dir_sym = data_parent.join("pufferpanel");
    std::os::unix::fs::symlink(&victim, &planted_dir_sym).unwrap();

    let err2 = snap2
        .restore()
        .expect_err("restore must refuse symlink planted where absent directory is expected");
    assert!(
        err2.contains("ENOTDIR") || err2.to_ascii_lowercase().contains("non-directory"),
        "expected ENOTDIR refusal, got: {err2}"
    );
    assert_eq!(std::fs::read(&victim_sentinel).unwrap(), b"DO_NOT_TOUCH");
    snap2.preserve_on_drop = false;
    drop(snap2);

    // Case 3: Captured directory target is replaced with a symlink to victim (containing a decoy
    // .af-version receipt). Restore must not follow the symlink into victim and must restore the
    // real directory cleanly.
    let host3 = root.join("host3");
    let env3 = crate::PackageExecutionEnv::isolated(&host3);
    let live_dir = host3.join("var/lib/pufferpanel");
    std::fs::create_dir_all(&live_dir).unwrap();
    std::fs::write(live_dir.join("database.db"), b"ORIGINAL_DB").unwrap();
    std::fs::write(victim.join(".af-version"), b"9.9.9-DECOY\n").unwrap();

    let mut snap3 = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env3, false)
        .expect("capture pufferpanel dir in host3");
    std::fs::remove_dir_all(&live_dir).unwrap();
    std::os::unix::fs::symlink(&victim, &live_dir).unwrap();

    snap3
        .restore()
        .expect("restore must replace symlink without following into victim");
    let meta3 = std::fs::symlink_metadata(&live_dir).unwrap();
    assert!(
        meta3.is_dir() && !meta3.file_type().is_symlink(),
        "restored target must be a real directory"
    );
    assert_eq!(
        std::fs::read(live_dir.join("database.db")).unwrap(),
        b"ORIGINAL_DB"
    );
    assert!(
        !live_dir.join(".af-version").exists(),
        "decoy receipt inside victim must not be copied through symlink"
    );
    assert_eq!(std::fs::read(&victim_sentinel).unwrap(), b"DO_NOT_TOUCH");
    assert_eq!(
        std::fs::read(victim.join(".af-version")).unwrap(),
        b"9.9.9-DECOY\n"
    );
    drop(snap3);

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_chown_nofollow_never_follows_symlink() {
    use std::ffi::OsStr;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-chown-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };

    let parent_fd = open_dir_chain_nofollow(&root, None, false).unwrap();

    // A dangling symlink distinguishes AT_SYMLINK_NOFOLLOW from symlink-following chown:
    // following chown returns ENOENT, whereas fchownat(..., AT_SYMLINK_NOFOLLOW) operates on
    // the symlink inode itself and succeeds for the owning uid/gid.
    let dangling = root.join("dangling-link");
    std::os::unix::fs::symlink("/nonexistent/state-restore/target", &dangling).unwrap();
    fchownat_nofollow(parent_fd.as_raw_fd(), OsStr::new("dangling-link"), uid, gid)
        .expect("fchownat with AT_SYMLINK_NOFOLLOW must act on the symlink itself, not ENOENT");

    // Opening a symlink pointing to a live target with O_NOFOLLOW (as fchown-on-fd requires)
    // must fail with ELOOP and never open the target.
    let victim = root.join("victim-file");
    std::fs::write(&victim, b"keep").unwrap();
    let live_link = root.join("live-link");
    std::os::unix::fs::symlink(&victim, &live_link).unwrap();
    let c_live = std::ffi::CString::new("live-link").unwrap();
    let raw = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_live.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    assert!(raw < 0, "O_NOFOLLOW open on symlink must fail");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ELOOP)
    );

    // Also prove swapping a private stage directory name for a symlink does not redirect
    // renameat or cleanup_private_stage_dir.
    let victim_dir = root.join("victim-dir");
    std::fs::create_dir_all(&victim_dir).unwrap();
    std::fs::write(victim_dir.join("keep.txt"), b"safe").unwrap();
    let (stage_name, stage_fd, stage_dev, stage_ino) =
        create_private_stage_dir(parent_fd.as_raw_fd(), "af-rt-test").unwrap();
    let staged_file_c = std::ffi::CString::new("staged").unwrap();
    let f_raw = unsafe {
        libc::openat(
            stage_fd.as_raw_fd(),
            staged_file_c.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    assert!(f_raw >= 0);
    {
        use std::io::Write;
        use std::os::fd::FromRawFd;
        let mut f = unsafe { std::fs::File::from_raw_fd(f_raw) };
        f.write_all(b"restored-via-fd").unwrap();
    }

    // Attacker renames stage_name aside and plants a symlink stage_name -> victim_dir.
    let hijacked = root.join("hijacked-stage");
    std::fs::rename(root.join(&stage_name), &hijacked).unwrap();
    std::os::unix::fs::symlink(&victim_dir, root.join(&stage_name)).unwrap();

    renameat_fd(
        stage_fd.as_raw_fd(),
        OsStr::new("staged"),
        parent_fd.as_raw_fd(),
        OsStr::new("target.db"),
    )
    .expect("renameat from pinned stage_fd must succeed despite swapped stage_name");
    cleanup_private_stage_dir(
        parent_fd.as_raw_fd(),
        &stage_name,
        stage_fd.as_raw_fd(),
        stage_dev,
        stage_ino,
    );

    assert_eq!(
        std::fs::read(root.join("target.db")).unwrap(),
        b"restored-via-fd"
    );
    assert_eq!(std::fs::read(victim_dir.join("keep.txt")).unwrap(), b"safe");
    assert_eq!(
        std::fs::read_dir(&victim_dir).unwrap().count(),
        1,
        "victim_dir must remain completely untouched"
    );

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_restore_round_trip_files_dirs_symlinks_and_absent() {
    use std::os::unix::fs::PermissionsExt;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-roundtrip-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let data_dir = root.join("var/lib/pufferpanel");
    let nested_dir = data_dir.join("templates");
    let excluded_dir = data_dir.join("servers");
    std::fs::create_dir_all(&nested_dir).unwrap();
    std::fs::create_dir_all(&excluded_dir).unwrap();
    let db_file = data_dir.join("database.db");
    std::fs::write(&db_file, b"SQLITE_V1").unwrap();
    std::fs::set_permissions(&db_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tpl_cfg = nested_dir.join("tpl1.json");
    std::fs::write(&tpl_cfg, b"{\"v\":1}").unwrap();
    let server_cfg = excluded_dir.join("srv1.json");
    std::fs::write(&server_cfg, b"{\"srv\":1}").unwrap();
    let internal_link = data_dir.join("current-tpl");
    std::os::unix::fs::symlink("templates/tpl1.json", &internal_link).unwrap();

    let unit_dir = root.join("etc/systemd/system");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let unit_file = unit_dir.join("pufferpanel.service");
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/sbin/pufferpanel\n").unwrap();

    // /etc/pufferpanel is intentionally absent at capture time.
    let config_dir = root.join("etc/pufferpanel");
    assert!(!config_dir.exists());

    let mut snap = PackageRuntimeSnapshot::capture(
        "pufferpanel",
        &["pufferpanel.service".into()],
        &env_cfg,
        false,
    )
    .expect("capture pufferpanel snapshot");

    // Mutate everything + create previously absent /etc/pufferpanel.
    std::fs::write(&db_file, b"SQLITE_V2_CORRUPT").unwrap();
    std::fs::write(&tpl_cfg, b"{\"v\":2}").unwrap();
    std::fs::write(&server_cfg, b"{\"srv\":2}").unwrap();
    std::fs::write(data_dir.join("extra.tmp"), b"new-junk").unwrap();
    std::fs::write(&unit_file, b"[Service]\nExecStart=/bin/false\n").unwrap();
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("config.json"), b"{}").unwrap();

    snap.restore()
        .expect("fd-relative restore round-trip must succeed");

    assert_eq!(std::fs::read(&db_file).unwrap(), b"SQLITE_V1");
    assert_eq!(
        std::fs::symlink_metadata(&db_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(std::fs::read(&tpl_cfg).unwrap(), b"{\"v\":1}");
    assert_eq!(
        std::fs::read(&server_cfg).unwrap(),
        b"{\"srv\":2}",
        "excluded bulk servers payload must be retained across restore"
    );
    assert!(!data_dir.join("extra.tmp").exists());
    assert_eq!(
        std::fs::read_link(&internal_link).unwrap(),
        PathBuf::from("templates/tpl1.json")
    );
    assert_eq!(
        std::fs::read(&unit_file).unwrap(),
        b"[Service]\nExecStart=/usr/sbin/pufferpanel\n"
    );
    assert!(
        !config_dir.exists(),
        "previously absent directory must be removed on restore"
    );

    // Zero leftover staging entries in parent dirs.
    for parent in [root.join("var/lib"), unit_dir] {
        for ent in std::fs::read_dir(&parent).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            assert!(
                !name.contains(".af-rt-"),
                "unexpected leftover staging entry {} in {}",
                name,
                parent.display()
            );
        }
    }

    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_restore_under_setgid_2775_parent_succeeds_without_leftovers() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-setgid-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Direct create_private_stage_dir inside a 2775 setgid parent clears S_ISGID to 0700.
    let sgid_dir = root.join("sgid-direct");
    std::fs::create_dir_all(&sgid_dir).unwrap();
    std::fs::set_permissions(&sgid_dir, std::fs::Permissions::from_mode(0o2775)).unwrap();
    let sgid_fd = open_dir_chain_nofollow(&sgid_dir, None, false).unwrap();
    let (sname, sfd, sdev, sino) = create_private_stage_dir(sgid_fd.as_raw_fd(), "af-rt-sgid")
        .expect("setgid parent must succeed");
    let st_mode = std::fs::symlink_metadata(sgid_dir.join(&sname))
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        st_mode, 0o700,
        "stage dir must have S_ISGID cleared to 0o700"
    );
    cleanup_private_stage_dir(sgid_fd.as_raw_fd(), &sname, sfd.as_raw_fd(), sdev, sino);
    assert_eq!(std::fs::read_dir(&sgid_dir).unwrap().count(), 0);

    // 2. Full capture + restore of directory and file under 2775 parents.
    let host = root.join("host");
    let env_cfg = crate::PackageExecutionEnv::isolated(&host);
    let var_lib = host.join("var/lib");
    let unit_dir = host.join("etc/systemd/system");
    let data_dir = var_lib.join("pufferpanel");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::set_permissions(&var_lib, std::fs::Permissions::from_mode(0o2775)).unwrap();
    std::fs::set_permissions(&unit_dir, std::fs::Permissions::from_mode(0o2775)).unwrap();
    std::fs::write(data_dir.join("database.db"), b"SGID_DB_V1").unwrap();
    let unit_file = unit_dir.join("pufferpanel.service");
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/sbin/pufferpanel\n").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture(
        "pufferpanel",
        &["pufferpanel.service".into()],
        &env_cfg,
        false,
    )
    .expect("capture under setgid parents");

    std::fs::write(data_dir.join("database.db"), b"SGID_DB_V2").unwrap();
    std::fs::write(&unit_file, b"[Service]\nExecStart=/bin/false\n").unwrap();

    snap.restore()
        .expect("restore under setgid 2775 parents must succeed");
    assert_eq!(
        std::fs::read(data_dir.join("database.db")).unwrap(),
        b"SGID_DB_V1"
    );
    assert_eq!(
        std::fs::read(&unit_file).unwrap(),
        b"[Service]\nExecStart=/usr/sbin/pufferpanel\n"
    );
    for dir in [&var_lib, &unit_dir] {
        for ent in std::fs::read_dir(dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            assert!(
                !name.contains(".af-rt-"),
                "unexpected stage leftover {} in {}",
                name,
                dir.display()
            );
        }
    }

    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_double_failure_preserves_old_tree() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_SWAP_IN_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-doublefail-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let data_dir = root.join("var/lib/pufferpanel");
    let servers_dir = data_dir.join("servers");
    std::fs::create_dir_all(&servers_dir).unwrap();
    std::fs::write(data_dir.join("database.db"), b"DB_V1").unwrap();
    // Excluded bulk payload not copied into snapshot.
    std::fs::write(servers_dir.join("precious-world.dat"), b"BULK_LIVE_DATA").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture pufferpanel");

    // Mutate live DB and update excluded payload.
    std::fs::write(data_dir.join("database.db"), b"DB_V2").unwrap();
    std::fs::write(servers_dir.join("precious-world.dat"), b"BULK_LIVE_V2").unwrap();

    // Inject blocker directory at target_path between move-old-aside and swap-in so BOTH
    // renameat(staged -> target) and renameat(old -> target) fail with ENOTEMPTY/EEXIST.
    let target_to_block = data_dir.clone();
    *RESTORE_BEFORE_SWAP_IN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
        if target_path == target_to_block {
            let _ = std::fs::create_dir_all(target_path);
            let _ = std::fs::write(target_path.join("blocker"), b"busy");
        }
    }));

    let err = snap
        .restore()
        .expect_err("double rename failure must return error");
    assert!(
        err.contains("pre-restore data preserved at"),
        "expected preserved path hint in error, got: {err}"
    );
    assert!(snap.preserve_on_drop);

    // Locate preserved stage/old and confirm the non-snapshotted bulk payload survived intact.
    let preserved_old = err
        .split("pre-restore data preserved at ")
        .nth(1)
        .map(PathBuf::from)
        .expect("preserved path must be reported");
    assert!(
        preserved_old.is_dir(),
        "preserved stage/old must survive double failure: {}",
        preserved_old.display()
    );
    assert_eq!(
        std::fs::read(preserved_old.join("servers/precious-world.dat")).unwrap(),
        b"BULK_LIVE_V2",
        "excluded non-snapshotted bulk payload must not be deleted on double failure"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_nested_exclusion_fd_relative_and_symlink_safe() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-nested-excl-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. PhotoPrism nested exclusion: var/lib/photoprism/storage/cache must be retained via fd-relative renameat.
    let host = root.join("host");
    let env_cfg = crate::PackageExecutionEnv::isolated(&host);
    let pp_dir = host.join("var/lib/photoprism");
    std::fs::create_dir_all(pp_dir.join("storage/cache")).unwrap();
    std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v1").unwrap();
    std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-v1").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
        .expect("capture photoprism");
    std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v2").unwrap();
    std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-v2-live").unwrap();

    snap.restore()
        .expect("photoprism restore must retain nested storage/cache");
    assert_eq!(
        std::fs::read(pp_dir.join("storage/config.yml")).unwrap(),
        b"cfg-v1"
    );
    assert_eq!(
        std::fs::read(pp_dir.join("storage/cache/thumb.jpg")).unwrap(),
        b"thumb-v2-live",
        "nested excluded storage/cache payload must be retained"
    );
    drop(snap);

    // 2. Symlink planted at intermediate component target/storage -> WRITABLE 0755 victim must fail
    // closed via O_NOFOLLOW (not merely EACCES on a read-only dir), killing R3.
    use std::os::unix::fs::MetadataExt;
    let victim = root.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(victim.join("sentinel"), b"untouched").unwrap();
    let victim_meta_before = std::fs::symlink_metadata(&victim).unwrap();
    let victim_mtime_before = (victim_meta_before.mtime(), victim_meta_before.mtime_nsec());

    let old_dir = root.join("old");
    let target_dir = root.join("target");
    std::fs::create_dir_all(old_dir.join("storage/cache")).unwrap();
    std::fs::write(old_dir.join("storage/cache/thumb.jpg"), b"payload").unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();
    std::os::unix::fs::symlink(&victim, target_dir.join("storage")).unwrap();

    let old_fd = open_dir_chain_nofollow(&old_dir, None, false).unwrap();
    let target_fd = open_dir_chain_nofollow(&target_dir, None, false).unwrap();
    let mut swap = CommittedSwap {
        target_path: target_dir.clone(),
        old_path: Some(old_dir.clone()),
        retained: Vec::new(),
    };
    let err = swap
        .retain_exclusions_fd(
            old_fd.as_raw_fd(),
            target_fd.as_raw_fd(),
            super::snapshot_policy::RuntimeFilter::for_target(
                "photoprism",
                &host.join("var/lib/photoprism"),
                Some(&host),
            ),
        )
        .expect_err("symlinked intermediate storage/ must be rejected by O_NOFOLLOW");
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("non-directory or symlink") || err_msg.contains("Too many levels"),
        "expected O_NOFOLLOW refusal, got: {err_msg}"
    );
    assert!(!victim.join("cache").exists());
    assert_eq!(
        std::fs::read(victim.join("sentinel")).unwrap(),
        b"untouched"
    );
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 1);
    let victim_meta_after = std::fs::symlink_metadata(&victim).unwrap();
    assert_eq!(
        (victim_meta_after.mtime(), victim_meta_after.mtime_nsec()),
        victim_mtime_before
    );

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_restore_stage_swapped_mid_restore_cannot_redirect() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_STAGE_SWAP_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp")
        .join(format!("af-state-restore-r1-swap-{}", uuid::Uuid::new_v4()));
    let victim = root.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(victim.join("keep.txt"), b"SAFE").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o555)).unwrap();
    let victim_meta_before = std::fs::symlink_metadata(&victim).unwrap();
    let victim_mtime_before = (victim_meta_before.mtime(), victim_meta_before.mtime_nsec());

    let host = root.join("host");
    let env_cfg = crate::PackageExecutionEnv::isolated(&host);
    let data_dir = host.join("var/lib/pufferpanel");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(data_dir.join("database.db"), b"ORIGINAL_V1").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture pufferpanel");
    std::fs::write(data_dir.join("database.db"), b"MUTATED_V2").unwrap();

    // Right before Phase 2 swaps target/staged, simulate a service-account attacker renaming
    // stage_dir_name aside and planting a symlink stage_dir_name -> read-only victim.
    let target_match = data_dir.clone();
    let victim_link = victim.clone();
    let swapped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let swapped_flag = swapped.clone();
    *RESTORE_BEFORE_STAGE_SWAP_HOOK.lock().unwrap() =
        Some(Box::new(move |target_path, stage_dir_name, _| {
            if target_path == target_match {
                let parent = target_path.parent().unwrap();
                let stage_path = parent.join(stage_dir_name);
                let hijacked =
                    parent.join(format!("{}.hijacked", stage_dir_name.to_string_lossy()));
                std::fs::rename(&stage_path, &hijacked).unwrap();
                std::os::unix::fs::symlink(&victim_link, &stage_path).unwrap();
                swapped_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));

    snap.restore()
        .expect("fd-relative restore must succeed despite mid-restore stage_dir_name symlink swap");
    assert!(
        swapped.load(std::sync::atomic::Ordering::SeqCst),
        "test hook must have fired"
    );
    assert_eq!(
        std::fs::read(data_dir.join("database.db")).unwrap(),
        b"ORIGINAL_V1"
    );
    assert_eq!(std::fs::read(victim.join("keep.txt")).unwrap(), b"SAFE");
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 1);
    let victim_meta_after = std::fs::symlink_metadata(&victim).unwrap();
    assert_eq!(
        (victim_meta_after.mtime(), victim_meta_after.mtime_nsec()),
        victim_mtime_before
    );

    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_root_chown_via_unshare_roundtrip() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD_ENV: &str = "AF_STATE_RESTORE_UNSHARE_ROOT_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let probe = std::process::Command::new("unshare")
            .args(["-r", "id", "-u"])
            .output();
        let Ok(out) = probe else {
            eprintln!("skipping root chown test: unshare not found");
            return;
        };
        if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != "0" {
            eprintln!("skipping root chown test: unshare -r not permitted");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new("unshare")
            .arg("-r")
            .arg(&exe)
            .args([
                "--exact",
                "package_lifecycle::version_verification_tests::runtime_snapshots::test_state_restore_root_chown_via_unshare_roundtrip",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .status()
            .expect("spawn unshare -r child test");
        assert!(status.success(), "unshare -r root chown round-trip failed");
        return;
    }

    assert_eq!(
        unsafe { libc::geteuid() },
        0,
        "expected euid 0 inside unshare -r"
    );
    unsafe { libc::umask(0o022) };
    let root = PathBuf::from("/var/tmp")
        .join(format!("af-state-restore-root-ns-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let data_dir = root.join("var/lib/pufferpanel");
    let sub_dir = data_dir.join("templates");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::set_permissions(&sub_dir, std::fs::Permissions::from_mode(0o2750)).unwrap();
    let suid_file = data_dir.join("helper");
    std::fs::write(&suid_file, b"HELPER_V1").unwrap();
    std::fs::set_permissions(&suid_file, std::fs::Permissions::from_mode(0o4755)).unwrap();
    std::os::unix::fs::symlink("helper", data_dir.join("helper-link")).unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture under euid 0");
    std::fs::write(&suid_file, b"HELPER_V2").unwrap();
    std::fs::set_permissions(&suid_file, std::fs::Permissions::from_mode(0o644)).unwrap();

    snap.restore()
        .expect("restore under euid 0 (fchown + fchmod + fchownat) must succeed");
    assert_eq!(std::fs::read(&suid_file).unwrap(), b"HELPER_V1");
    assert_eq!(
        std::fs::symlink_metadata(&suid_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o4755,
        "fchmod after fchown must preserve setuid bit"
    );
    assert_eq!(
        std::fs::symlink_metadata(&sub_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o2750,
        "fchmod after fchown must preserve setgid bit on subdir"
    );
    assert!(data_dir.join("helper-link").is_symlink());

    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_retain_hooks_reject_target_symlink_and_survive_stage_swap() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_RETAIN_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-retain-hooks-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Case 1a: replace target/storage with symlink -> writable 0755 victim after swap-in, before retain.
    {
        let case_root = root.join("case1a");
        let victim = case_root.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(victim.join("keep.txt"), b"SAFE1A").unwrap();
        let vm = std::fs::symlink_metadata(&victim).unwrap();
        let victim_mtime = (vm.mtime(), vm.mtime_nsec());

        let host = case_root.join("host");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp_dir = host.join("var/lib/photoprism");
        std::fs::create_dir_all(pp_dir.join("storage/cache")).unwrap();
        std::fs::create_dir_all(pp_dir.join("originals")).unwrap();
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v1").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-v1").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-v1").unwrap();

        let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism case1a");
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v2").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-live").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-live").unwrap();

        let target_match = pp_dir.clone();
        let victim_link = victim.clone();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_flag = fired.clone();
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
            if target_path == target_match {
                let storage = target_path.join("storage");
                let moved = target_path.join("storage.moved");
                std::fs::rename(&storage, &moved).unwrap();
                std::os::unix::fs::symlink(&victim_link, &storage).unwrap();
                fired_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));

        let err = snap
            .restore()
            .expect_err("symlinked target/storage before retain must fail closed");
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = None;
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            err.contains("non-directory or symlink") || err.contains("Too many levels"),
            "unexpected error: {err}"
        );
        assert!(!victim.join("cache").exists());
        assert_eq!(std::fs::read(victim.join("keep.txt")).unwrap(), b"SAFE1A");
        assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 1);
        let vm_after = std::fs::symlink_metadata(&victim).unwrap();
        assert_eq!((vm_after.mtime(), vm_after.mtime_nsec()), victim_mtime);
        assert_eq!(
            std::fs::read(pp_dir.join("storage/cache/thumb.jpg")).unwrap(),
            b"thumb-live"
        );
        assert_eq!(
            std::fs::read(pp_dir.join("originals/pic.jpg")).unwrap(),
            b"pic-live"
        );
        snap.preserve_on_drop = false;
    }

    // Case 1b: replace target root var/lib/photoprism itself with symlink -> writable 0755 victim
    // after swap-in and before open_subdir_nofollow_io opens target_name for retain_exclusions_fd.
    {
        let case_root = root.join("case1b");
        let victim = case_root.join("victim");
        std::fs::create_dir_all(victim.join("storage")).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(
            victim.join("storage"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(victim.join("keep.txt"), b"SAFE1B").unwrap();
        let vm = std::fs::symlink_metadata(&victim).unwrap();
        let victim_mtime = (vm.mtime(), vm.mtime_nsec());

        let host = case_root.join("host");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp_dir = host.join("var/lib/photoprism");
        std::fs::create_dir_all(pp_dir.join("storage/cache")).unwrap();
        std::fs::create_dir_all(pp_dir.join("originals")).unwrap();
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v1").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-v1").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-v1").unwrap();

        let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism case1b");
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v2").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-live").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-live").unwrap();

        let target_match = pp_dir.clone();
        let victim_link = victim.clone();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_flag = fired.clone();
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
            if target_path == target_match {
                let moved = target_path.parent().unwrap().join("photoprism.moved");
                std::fs::rename(target_path, &moved).unwrap();
                std::os::unix::fs::symlink(&victim_link, target_path).unwrap();
                fired_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));

        let err = snap
            .restore()
            .expect_err("symlinked target root before retain must be rejected by O_NOFOLLOW (R4)");
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = None;
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            err.contains("Failed to open directories for retaining runtime payloads"),
            "unexpected error: {err}"
        );
        assert!(!victim.join("originals").exists());
        assert!(!victim.join("storage/cache").exists());
        assert_eq!(std::fs::read(victim.join("keep.txt")).unwrap(), b"SAFE1B");
        let vm_after = std::fs::symlink_metadata(&victim).unwrap();
        assert_eq!((vm_after.mtime(), vm_after.mtime_nsec()), victim_mtime);
        assert_eq!(
            std::fs::read(pp_dir.join("storage/cache/thumb.jpg")).unwrap(),
            b"thumb-live"
        );
        assert_eq!(
            std::fs::read(pp_dir.join("originals/pic.jpg")).unwrap(),
            b"pic-live"
        );
        snap.preserve_on_drop = false;
    }

    // Case 2: swap stage_dir_name for a symlink -> writable 0755 victim after swap-in,
    // before retain_exclusions_fd runs. Fd-relative retain must succeed and leave victim untouched.
    {
        let case_root = root.join("case2");
        let victim = case_root.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(victim.join("keep.txt"), b"SAFE2").unwrap();
        let vm = std::fs::symlink_metadata(&victim).unwrap();
        let victim_mtime = (vm.mtime(), vm.mtime_nsec());

        let host = case_root.join("host");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp_dir = host.join("var/lib/photoprism");
        std::fs::create_dir_all(pp_dir.join("storage/cache")).unwrap();
        std::fs::create_dir_all(pp_dir.join("originals")).unwrap();
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v1").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-v1").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-v1").unwrap();

        let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism case2");
        std::fs::write(pp_dir.join("storage/config.yml"), b"cfg-v2").unwrap();
        std::fs::write(pp_dir.join("storage/cache/thumb.jpg"), b"thumb-live-2").unwrap();
        std::fs::write(pp_dir.join("originals/pic.jpg"), b"pic-live-2").unwrap();

        let target_match = pp_dir.clone();
        let victim_link = victim.clone();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_flag = fired.clone();
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() =
            Some(Box::new(move |target_path, stage_dir_name, _| {
                if target_path == target_match {
                    let parent = target_path.parent().unwrap();
                    let stage_path = parent.join(stage_dir_name);
                    let hijacked =
                        parent.join(format!("{}.hijacked", stage_dir_name.to_string_lossy()));
                    std::fs::rename(&stage_path, &hijacked).unwrap();
                    std::os::unix::fs::symlink(&victim_link, &stage_path).unwrap();
                    fired_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }));

        snap.restore().expect(
            "fd-relative retain_exclusions_fd must succeed despite stage_dir_name symlink swap (R7)",
        );
        *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = None;
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            std::fs::read(pp_dir.join("storage/config.yml")).unwrap(),
            b"cfg-v1"
        );
        assert_eq!(
            std::fs::read(pp_dir.join("storage/cache/thumb.jpg")).unwrap(),
            b"thumb-live-2"
        );
        assert_eq!(
            std::fs::read(pp_dir.join("originals/pic.jpg")).unwrap(),
            b"pic-live-2"
        );
        assert_eq!(std::fs::read(victim.join("keep.txt")).unwrap(), b"SAFE2");
        assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 1);
        let vm_after = std::fs::symlink_metadata(&victim).unwrap();
        assert_eq!((vm_after.mtime(), vm_after.mtime_nsec()), victim_mtime);
    }

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_multi_target_revert_failure_preserves_old_and_reports_path() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_SWAP_IN_HOOK.lock() {
                *g = None;
            }
            if let Ok(mut g) = RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-revert-report-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let data_dir = root.join("var/lib/pufferpanel");
    let servers_dir = data_dir.join("servers");
    std::fs::create_dir_all(&servers_dir).unwrap();
    std::fs::write(data_dir.join("database.db"), b"DB_V1").unwrap();
    std::fs::write(servers_dir.join("world.dat"), b"WORLD_V1").unwrap();

    let unit_dir = root.join("etc/systemd/system");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let unit_file = unit_dir.join("pufferpanel.service");
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/sbin/pufferpanel\n").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture(
        "pufferpanel",
        &["pufferpanel.service".to_string()],
        &env_cfg,
        false,
    )
    .expect("capture pufferpanel with two targets");

    std::fs::write(data_dir.join("database.db"), b"DB_V2").unwrap();
    std::fs::write(servers_dir.join("world.dat"), b"WORLD_LIVE_UNIQUE").unwrap();
    std::fs::write(
        &unit_file,
        b"[Service]\nExecStart=/usr/sbin/pufferpanel-v2\n",
    )
    .unwrap();

    // Target 1 (var/lib/pufferpanel) commits cleanly. Target 2 (pufferpanel.service) fails swap-in
    // because a non-empty dir is planted at unit_file. Then Target 1's revert() move-back is blocked
    // by planting a non-empty dir at var/lib/pufferpanel.
    let unit_to_fail = unit_file.clone();
    *RESTORE_BEFORE_SWAP_IN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
        if target_path == unit_to_fail {
            let _ = std::fs::create_dir_all(target_path);
            let _ = std::fs::write(target_path.join("blocker"), b"busy");
        }
    }));

    let data_to_block = data_dir.clone();
    let captured_stage = std::sync::Arc::new(std::sync::Mutex::new(None::<PathBuf>));
    let captured_stage_cb = captured_stage.clone();
    *RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock().unwrap() =
        Some(Box::new(move |target_path, stage_dir_name, _| {
            if target_path == data_to_block {
                let preserved = target_path
                    .parent()
                    .unwrap()
                    .join(stage_dir_name)
                    .join("old");
                *captured_stage_cb.lock().unwrap() = Some(preserved);
                let _ = std::fs::create_dir_all(target_path);
                let _ = std::fs::write(target_path.join("blocker"), b"revert-blocked");
            }
        }));

    let err = snap
        .restore()
        .expect_err("multi-target restore with blocked revert must return error");
    assert!(snap.preserve_on_drop);
    let expected_preserved = captured_stage
        .lock()
        .unwrap()
        .clone()
        .expect("revert move-back hook must have fired for target 1");
    assert!(
        err.contains("rollback of earlier runtime swaps incomplete:"),
        "expected incomplete rollback suffix in returned error, got: {err}"
    );
    assert!(
        err.contains(&expected_preserved.display().to_string()),
        "returned error must report preserved path {}, got: {err}",
        expected_preserved.display()
    );
    // Kills R6: stage/old and its excluded bulk payload must still exist on disk.
    assert!(
        expected_preserved.is_dir(),
        "stage/old must not be deleted on revert move-back failure (R6): {}",
        expected_preserved.display()
    );
    assert_eq!(
        std::fs::read(expected_preserved.join("servers/world.dat")).unwrap(),
        b"WORLD_LIVE_UNIQUE",
        "excluded bulk payload must survive in stage/old after revert move-back failure"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_restore_does_not_invent_dirs_created_after_capture() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-newdir-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);

    let data = root.join("var/lib/pufferpanel");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("database.db"), b"DB1").unwrap();
    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture pufferpanel");

    // A failed update creates new directories after the snapshot (both without receipts and
    // with an untracked receipt): all of them must disappear on restore.
    std::fs::create_dir_all(data.join("newdir/sub")).unwrap();
    std::fs::write(data.join("newdir/sub/f.txt"), b"F").unwrap();
    std::fs::create_dir_all(data.join("emptynew")).unwrap();
    std::fs::set_permissions(data.join("newdir"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(
        data.join("emptynew"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::create_dir_all(data.join("receiptdir")).unwrap();
    std::fs::set_permissions(
        data.join("receiptdir"),
        std::fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    std::fs::write(data.join("receiptdir/.af-version"), b"9.9.9\n").unwrap();
    std::fs::write(data.join("database.db"), b"DB2").unwrap();

    snap.restore().expect("restore");
    assert_eq!(std::fs::read(data.join("database.db")).unwrap(), b"DB1");

    let invented: Vec<_> = ["newdir", "newdir/sub", "emptynew", "receiptdir"]
        .iter()
        .filter(|r| data.join(r).exists())
        .collect();
    assert!(
        invented.is_empty(),
        "restore invented dirs absent from the snapshot: {invented:?}"
    );

    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_created_parent_under_setgid_target_root_and_verify() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RETAIN_AFTER_PARENT_MKDIR_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-sgid-parent-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Part A: photoprism root is 2775; storage/ (0750) + storage/cache are added
    // after capture. Restore must create storage/ via ensure_target_parent_fd, clear inherited
    // S_ISGID during verification, retain storage/cache, and apply live 0750 mode.
    {
        let host = root.join("host_a");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp = host.join("var/lib/photoprism");
        std::fs::create_dir_all(&pp).unwrap();
        std::fs::write(pp.join("settings.yml"), b"v1").unwrap();
        std::fs::set_permissions(&pp, std::fs::Permissions::from_mode(0o2775)).unwrap();

        let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism without storage/");
        std::fs::create_dir_all(pp.join("storage/cache")).unwrap();
        std::fs::write(pp.join("storage/cache/thumb.jpg"), b"thumb-live").unwrap();
        std::fs::set_permissions(pp.join("storage"), std::fs::Permissions::from_mode(0o750))
            .unwrap();
        std::fs::write(pp.join("settings.yml"), b"v2").unwrap();

        snap.restore()
            .expect("restore must create storage/ under setgid root and retain storage/cache");
        assert_eq!(std::fs::read(pp.join("settings.yml")).unwrap(), b"v1");
        assert_eq!(
            std::fs::read(pp.join("storage/cache/thumb.jpg")).unwrap(),
            b"thumb-live"
        );
        let storage_mode = std::fs::symlink_metadata(pp.join("storage"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(
            storage_mode, 0o750,
            "created parent must get live 0750 mode (not 0700 or 2750)"
        );
        let leftovers: Vec<_> = std::fs::read_dir(host.join("var/lib"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".af-rt-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover stage dirs: {leftovers:?}");
        drop(snap);
    }

    // Part B: attacker swaps newly mkdirat'd storage/ for a non-empty 0755 dir
    // before openat; ensure_target_parent_fd must reject it on ownership/mode/empty verification.
    {
        let host = root.join("host_b");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp = host.join("var/lib/photoprism");
        std::fs::create_dir_all(&pp).unwrap();
        std::fs::write(pp.join("settings.yml"), b"v1").unwrap();
        std::fs::set_permissions(&pp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism part B");
        std::fs::create_dir_all(pp.join("storage/cache")).unwrap();
        std::fs::write(pp.join("storage/cache/thumb.jpg"), b"thumb-live-b").unwrap();
        std::fs::write(pp.join("settings.yml"), b"v2").unwrap();

        let attacker = root.join("attacker_storage");
        std::fs::create_dir_all(&attacker).unwrap();
        std::fs::set_permissions(&attacker, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(attacker.join("planted.txt"), b"BAD").unwrap();

        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_cb = fired.clone();
        let attacker_cb = attacker.clone();
        let pp_cb = pp.clone();
        *RETAIN_AFTER_PARENT_MKDIR_HOOK.lock().unwrap() = Some(Box::new(move |_dir_fd, part| {
            if part == std::ffi::OsStr::new("storage") {
                let target_storage = pp_cb.join(part);
                let aside = pp_cb.join("storage.orig");
                std::fs::rename(&target_storage, &aside).unwrap();
                std::fs::rename(&attacker_cb, &target_storage).unwrap();
                fired_cb.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));

        let err = snap
            .restore()
            .expect_err("tampered created parent dir must fail verification (N5b)");
        *RETAIN_AFTER_PARENT_MKDIR_HOOK.lock().unwrap() = None;
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            err.contains("verification"),
            "expected verification failure error, got: {err}"
        );
        // Live payload survived revert back to var/lib/photoprism.
        assert_eq!(
            std::fs::read(pp.join("storage/cache/thumb.jpg")).unwrap(),
            b"thumb-live-b"
        );
        snap.preserve_on_drop = false;
        drop(snap);
    }

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_renameat_noreplace_semantics() {
    use std::ffi::OsStr;
    use std::os::fd::AsRawFd;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-noreplace-{}",
        uuid::Uuid::new_v4()
    ));
    let src = root.join("src");
    let dst = root.join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    let sfd = std::fs::File::open(&src).unwrap();
    let dfd = std::fs::File::open(&dst).unwrap();
    let mv = |n: &str| {
        renameat_noreplace_fd(
            sfd.as_raw_fd(),
            OsStr::new(n),
            dfd.as_raw_fd(),
            OsStr::new(n),
        )
    };

    // a) destination absent -> moved
    std::fs::write(src.join("a"), b"A").unwrap();
    mv("a").expect("a: move into absent dst");
    assert_eq!(std::fs::read(dst.join("a")).unwrap(), b"A");
    assert!(!src.join("a").exists());

    // b) destination regular file -> EEXIST, both untouched
    std::fs::write(src.join("b"), b"SRC").unwrap();
    std::fs::write(dst.join("b"), b"DST").unwrap();
    let e = mv("b").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "b: {e}");
    assert_eq!(std::fs::read(dst.join("b")).unwrap(), b"DST");
    assert_eq!(std::fs::read(src.join("b")).unwrap(), b"SRC");

    // c) destination empty dir, source dir -> EEXIST (plain rename would replace it)
    std::fs::create_dir(src.join("c")).unwrap();
    std::fs::write(src.join("c/x"), b"X").unwrap();
    std::fs::create_dir(dst.join("c")).unwrap();
    let e = mv("c").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "c: {e}");
    assert!(dst.join("c").is_dir() && std::fs::read_dir(dst.join("c")).unwrap().count() == 0);
    assert_eq!(std::fs::read(src.join("c/x")).unwrap(), b"X");

    // d) destination dangling symlink -> EEXIST, symlink untouched
    std::os::unix::fs::symlink("nowhere", dst.join("d")).unwrap();
    std::fs::write(src.join("d"), b"D").unwrap();
    let e = mv("d").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "d: {e}");
    assert!(std::fs::symlink_metadata(dst.join("d"))
        .unwrap()
        .file_type()
        .is_symlink());

    // e) source missing -> NotFound
    let e = mv("missing").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "e: {e}");

    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn test_state_restore_cleanup_refuses_mount_crossing_and_cleans_same_fs() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    const CHILD: &str = "AF_STATE_RESTORE_MOUNT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let ok = std::process::Command::new("unshare")
            .args(["-rm", "true"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("skipping mount-crossing cleanup test: unshare -rm not permitted");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new("unshare")
            .arg("-rm")
            .arg(&exe)
            .args([
                "--exact",
                "package_lifecycle::version_verification_tests::runtime_snapshots::test_state_restore_cleanup_refuses_mount_crossing_and_cleans_same_fs",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "mount-crossing child failed\nstdout:\n{so}\nstderr:\n{se}"
        );
        assert!(so.contains("1 passed"), "child did not run the test:\n{so}");
        return;
    }

    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-mnt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let parent = std::fs::File::open(&root).unwrap();

    // 1) A nested tmpfs mount inside stage/old must survive cleanup (EXDEV refusal).
    let (sname, sfd, sdev, sino) =
        create_private_stage_dir(parent.as_raw_fd(), "af-rt-mnttest").unwrap();
    let stage = root.join(&sname);
    let mnt = stage.join("old/mnt");
    std::fs::create_dir_all(&mnt).unwrap();
    let c_mnt = std::ffi::CString::new(mnt.as_os_str().as_encoded_bytes()).unwrap();
    let rc = unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            c_mnt.as_ptr(),
            c"tmpfs".as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    assert_eq!(rc, 0, "mount tmpfs: {}", std::io::Error::last_os_error());
    std::fs::write(mnt.join("precious"), b"ON-OTHER-FS").unwrap();
    std::fs::create_dir_all(mnt.join("deep/er")).unwrap();
    std::fs::write(mnt.join("deep/er/file"), b"DEEP").unwrap();
    cleanup_private_stage_dir(parent.as_raw_fd(), &sname, sfd.as_raw_fd(), sdev, sino);
    assert_eq!(
        std::fs::read(mnt.join("precious")).unwrap(),
        b"ON-OTHER-FS",
        "cleanup crossed into a mounted filesystem (N6)"
    );
    assert_eq!(std::fs::read(mnt.join("deep/er/file")).unwrap(), b"DEEP");
    assert!(
        stage.is_dir(),
        "stage dir must survive when a child could not be removed"
    );
    unsafe { libc::umount2(c_mnt.as_ptr(), libc::MNT_DETACH) };

    // 2) Same-filesystem cleanup still removes everything, incl. 0500/0000 dirs, symlinks, FIFOs.
    let victim = root.join("victim.txt");
    std::fs::write(&victim, b"VICTIM").unwrap();
    let (sname2, sfd2, sdev2, sino2) =
        create_private_stage_dir(parent.as_raw_fd(), "af-rt-mnttest2").unwrap();
    let stage2 = root.join(&sname2);
    std::fs::create_dir_all(stage2.join("old/a/b/c")).unwrap();
    std::fs::write(stage2.join("old/a/b/c/f"), b"F").unwrap();
    std::fs::write(stage2.join("old/a/g"), b"G").unwrap();
    std::os::unix::fs::symlink(&victim, stage2.join("old/a/link")).unwrap();
    std::os::unix::fs::symlink(&root, stage2.join("old/dirlink")).unwrap();
    let fifo =
        std::ffi::CString::new(stage2.join("old/fifo").as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::fs::create_dir_all(stage2.join("staged/x")).unwrap();
    std::fs::set_permissions(
        stage2.join("old/a/b/c"),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    std::fs::set_permissions(
        stage2.join("old/a/b"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    std::fs::set_permissions(
        stage2.join("staged/x"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    cleanup_private_stage_dir(parent.as_raw_fd(), &sname2, sfd2.as_raw_fd(), sdev2, sino2);
    assert!(!stage2.exists(), "same-fs stage dir must be fully removed");
    assert_eq!(std::fs::read(&victim).unwrap(), b"VICTIM");
    assert!(root.is_dir());

    drop(sfd);
    drop(sfd2);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_retain_conflict_fails_closed_without_replacing() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_RETAIN_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-conflict-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);

    let pp = root.join("var/lib/photoprism");
    std::fs::create_dir_all(pp.join("originals")).unwrap();
    std::fs::write(pp.join("settings.yml"), b"v1").unwrap();
    std::fs::write(pp.join("originals/pic.jpg"), b"pic-v1").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
        .expect("capture photoprism");
    std::fs::write(pp.join("settings.yml"), b"v2").unwrap();
    std::fs::write(pp.join("originals/pic.jpg"), b"pic-live").unwrap();

    // Plant an empty directory at target/originals before retain runs. Plain renameat (N4) would
    // silently replace an empty directory; renameat_noreplace_fd must fail with Conflicting snapshot payload.
    let target_match = pp.clone();
    *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
        if target_path == target_match {
            std::fs::create_dir_all(target_path.join("originals")).unwrap();
        }
    }));

    let err = snap
        .restore()
        .expect_err("existing empty dir at target/originals must trigger conflict (N4)");
    *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() = None;
    assert!(
        err.contains("Conflicting snapshot payload"),
        "expected conflict error, got: {err}"
    );
    assert_eq!(
        std::fs::read(pp.join("originals/pic.jpg")).unwrap(),
        b"pic-live"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_retained_revert_failure_names_payload_target_and_stage_old() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_SWAP_IN_HOOK.lock() {
                *g = None;
            }
            if let Ok(mut g) = RESTORE_BEFORE_RETAIN_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-retained-rev-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);

    let pp = root.join("var/lib/photoprism");
    std::fs::create_dir_all(pp.join("storage/cache")).unwrap();
    std::fs::write(pp.join("storage/config.yml"), b"cfg-v1").unwrap();
    std::fs::write(pp.join("storage/cache/thumb.jpg"), b"thumb-v1").unwrap();

    let unit_dir = root.join("etc/systemd/system");
    std::fs::create_dir_all(&unit_dir).unwrap();
    let unit_file = unit_dir.join("photoprism.service");
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/bin/photoprism\n").unwrap();

    let mut snap = PackageRuntimeSnapshot::capture(
        "photoprism",
        &["photoprism.service".to_string()],
        &env_cfg,
        false,
    )
    .expect("capture photoprism with unit");
    std::fs::write(pp.join("storage/config.yml"), b"cfg-v2").unwrap();
    std::fs::write(pp.join("storage/cache/thumb.jpg"), b"thumb-live").unwrap();
    std::fs::write(&unit_file, b"[Service]\nExecStart=/usr/bin/photoprism-v2\n").unwrap();

    // Capture Target 1's stage/old path when Target 1 commits.
    let pp_match = pp.clone();
    let t1_old = std::sync::Arc::new(std::sync::Mutex::new(None::<PathBuf>));
    let t1_old_cb = t1_old.clone();
    *RESTORE_BEFORE_RETAIN_HOOK.lock().unwrap() =
        Some(Box::new(move |target_path, stage_dir_name, _| {
            if target_path == pp_match {
                let preserved = target_path
                    .parent()
                    .unwrap()
                    .join(stage_dir_name)
                    .join("old");
                *t1_old_cb.lock().unwrap() = Some(preserved);
            }
        }));

    // When Target 2 (unit_file) swaps in: fail Target 2 AND plant a non-empty dir at
    // Target 1's stage/old/storage/cache so CommittedRuntimeSwap::revert's renameat_fd fails
    // with ENOTEMPTY while the retained payload genuinely remains at var/lib/photoprism/storage/cache.
    let unit_match = unit_file.clone();
    let t1_old_swap = t1_old.clone();
    *RESTORE_BEFORE_SWAP_IN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
        if target_path == unit_match {
            let _ = std::fs::create_dir_all(target_path);
            let _ = std::fs::write(target_path.join("blocker"), b"busy");
            if let Some(old_dir) = t1_old_swap.lock().unwrap().as_ref() {
                let blocker = old_dir.join("storage/cache");
                let _ = std::fs::create_dir_all(&blocker);
                let _ = std::fs::write(blocker.join("block"), b"nonempty");
            }
        }
    }));

    let err = snap
        .restore()
        .expect_err("retained-payload revert renameat failure must return error");
    let preserved_old = t1_old.lock().unwrap().clone().expect("stage/old captured");
    let live_payload_path = pp.join("storage/cache");

    // The error names payload, actual live target location, and stage/old.
    assert!(
        err.contains("storage/cache"),
        "expected retained payload rel path in error (N3), got: {err}"
    );
    assert!(
        err.contains(&live_payload_path.display().to_string()),
        "expected actual live payload path {} in error, got: {err}",
        live_payload_path.display()
    );
    assert!(
        err.contains(&preserved_old.display().to_string()),
        "expected preserved stage/old path {} in error (N3), got: {err}",
        preserved_old.display()
    );
    assert_eq!(
        std::fs::read(live_payload_path.join("thumb.jpg")).unwrap(),
        b"thumb-live",
        "retained payload must still exist at live target path"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_absent_err_reports_revert_failures() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_SWAP_IN_HOOK.lock() {
                *g = None;
            }
            if let Ok(mut g) = RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-absent-err-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);

    let data_dir = root.join("var/lib/pufferpanel");
    std::fs::create_dir_all(data_dir.join("servers")).unwrap();
    std::fs::write(data_dir.join("database.db"), b"DB1").unwrap();
    std::fs::write(data_dir.join("servers/world.dat"), b"W1").unwrap();
    std::fs::create_dir_all(root.join("etc/systemd/system")).unwrap();

    // Capture while etc/systemd/system/pufferpanel.service.d/20-aetherflow.conf is Absent
    // (and its parent pufferpanel.service.d does not exist yet so Phase 1 skips it cleanly).
    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture pufferpanel");
    std::fs::write(data_dir.join("database.db"), b"DB2").unwrap();
    std::fs::write(data_dir.join("servers/world.dat"), b"W_LIVE").unwrap();

    // During Phase 2 (after Phase 1 passed), plant a symlink at pufferpanel.service.d so the
    // Absent removal loop fails with absent_err and reverts committed Target 1.
    let dropin_dir = root.join("etc/systemd/system/pufferpanel.service.d");
    let symlink_target = root.join("outside");
    std::fs::create_dir_all(&symlink_target).unwrap();
    let data_match = data_dir.clone();
    *RESTORE_BEFORE_SWAP_IN_HOOK.lock().unwrap() = Some(Box::new(move |target_path, _, _| {
        if target_path == data_match && !dropin_dir.exists() {
            std::os::unix::fs::symlink(&symlink_target, &dropin_dir).unwrap();
        }
    }));

    // Block Target 1's move-back during absent_err rollback.
    let data_to_block = data_dir.clone();
    let captured_old = std::sync::Arc::new(std::sync::Mutex::new(None::<PathBuf>));
    let captured_old_cb = captured_old.clone();
    *RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock().unwrap() =
        Some(Box::new(move |target_path, stage_dir_name, _| {
            if target_path == data_to_block {
                let preserved = target_path
                    .parent()
                    .unwrap()
                    .join(stage_dir_name)
                    .join("old");
                *captured_old_cb.lock().unwrap() = Some(preserved);
                let _ = std::fs::create_dir_all(target_path);
                let _ = std::fs::write(target_path.join("blocker"), b"busy");
            }
        }));

    let err = snap
        .restore()
        .expect_err("absent_err with blocked revert must return error");
    let expected_preserved = captured_old
        .lock()
        .unwrap()
        .clone()
        .expect("revert hook must have fired");
    // Kills N2: absent_err branch must append collected revert errors and preserved path.
    assert!(
        err.contains("rollback of earlier runtime swaps incomplete:"),
        "expected incomplete rollback suffix in absent_err (N2), got: {err}"
    );
    assert!(
        err.contains(&expected_preserved.display().to_string()),
        "expected preserved path {} in absent_err (N2), got: {err}",
        expected_preserved.display()
    );
    assert_eq!(
        std::fs::read(expected_preserved.join("servers/world.dat")).unwrap(),
        b"W_LIVE"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_backup_sweep_refuses_mount_at_sibling() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD: &str = "AF_STATE_RESTORE_SWEEP_MOUNT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let ok = std::process::Command::new("unshare")
            .args(["-rm", "true"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("skipping backup sweep mount test: unshare -rm not permitted");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new("unshare")
            .arg("-rm")
            .arg(&exe)
            .args([
                "--exact",
                "package_lifecycle::version_verification_tests::runtime_snapshots::test_state_restore_backup_sweep_refuses_mount_at_sibling",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let so = String::from_utf8_lossy(&out.stdout);
        let se = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "sweep child failed\nstdout:\n{so}\nstderr:\n{se}"
        );
        assert!(so.contains("1 passed"), "child did not run the test:\n{so}");
        return;
    }

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    unsafe { libc::umask(0o022) };
    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-sweep-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env_cfg = crate::PackageExecutionEnv::isolated(&root);

    let data = root.join("var/lib/pufferpanel");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("database.db"), b"DB1").unwrap();
    let mut snap = PackageRuntimeSnapshot::capture("pufferpanel", &[], &env_cfg, false)
        .expect("capture pufferpanel");

    // Mount tmpfs AT the backup sibling name (sweep must use parent_st.st_dev).
    let mnt = root.join("var/lib/pufferpanel.af-backup.111");
    std::fs::create_dir_all(&mnt).unwrap();
    let c_mnt = std::ffi::CString::new(mnt.as_os_str().as_encoded_bytes()).unwrap();
    let rc = unsafe {
        libc::mount(
            c"tmpfs".as_ptr(),
            c_mnt.as_ptr(),
            c"tmpfs".as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    assert_eq!(rc, 0, "mount tmpfs: {}", std::io::Error::last_os_error());
    std::fs::write(mnt.join(".af-archive-owner"), b"pufferpanel\n").unwrap();
    std::fs::write(mnt.join("precious"), b"ON-OTHER-FS").unwrap();

    // Same-fs owned sibling must still be swept cleanly.
    let same = root.join("var/lib/pufferpanel.af-backup.222");
    std::fs::create_dir_all(same.join("sub")).unwrap();
    std::fs::write(same.join(".af-archive-owner"), b"pufferpanel\n").unwrap();
    std::fs::write(same.join("sub/f"), b"F").unwrap();
    std::fs::write(data.join("database.db"), b"DB2").unwrap();

    snap.restore().expect("restore");
    assert_eq!(std::fs::read(data.join("database.db")).unwrap(), b"DB1");
    let precious = std::fs::read(mnt.join("precious")).ok();
    let same_exists = same.exists();

    unsafe { libc::umount2(c_mnt.as_ptr(), libc::MNT_DETACH) };
    drop(snap);
    force_remove_backup_tree(&root);
    assert_eq!(
        precious.as_deref(),
        Some(&b"ON-OTHER-FS"[..]),
        "sweep crossed into a mount at the sibling name (L9)"
    );
    assert!(!same_exists, "same-fs owned sibling must still be swept");
}

#[cfg(unix)]
const TEST_WALK_DEPTH_CAP: usize = 4096;

#[cfg(unix)]
fn cleanup_deep_test_root(root: &Path) {
    assert!(
        root.to_string_lossy()
            .starts_with("/var/tmp/af-state-restore-"),
        "Refusing bounded rm outside /var/tmp/af-state-restore-*: {}",
        root.display()
    );
    let _ = std::process::Command::new("rm")
        .args(["-rf", "--one-file-system", "--"])
        .arg(root)
        .status();
}

#[cfg(unix)]
fn build_deep_dir_chain_fd(
    base: &Path,
    top: &str,
    depth: usize,
    receipt: bool,
    leaf_file: Option<&[u8]>,
) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    assert!(
        depth <= 5000,
        "Refusing to build runaway test fixture of depth {depth}"
    );
    let base_f = std::fs::File::open(base).unwrap();
    let c_top = std::ffi::CString::new(top).unwrap();
    assert_eq!(
        unsafe { libc::mkdirat(base_f.as_raw_fd(), c_top.as_ptr(), 0o755) },
        0
    );
    let raw = unsafe {
        libc::openat(
            base_f.as_raw_fd(),
            c_top.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    assert!(raw >= 0);
    let mut cur = unsafe { OwnedFd::from_raw_fd(raw) };
    let d = c"d";
    for _ in 0..depth {
        assert_eq!(
            unsafe { libc::mkdirat(cur.as_raw_fd(), d.as_ptr(), 0o755) },
            0
        );
        let raw = unsafe {
            libc::openat(
                cur.as_raw_fd(),
                d.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        assert!(raw >= 0);
        cur = unsafe { OwnedFd::from_raw_fd(raw) };
    }
    if receipt {
        let r = unsafe {
            libc::openat(
                cur.as_raw_fd(),
                c".af-version".as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
                0o644,
            )
        };
        assert!(r >= 0);
        unsafe { libc::close(r) };
    }
    if let Some(bytes) = leaf_file {
        use std::io::Write;
        let r = unsafe {
            libc::openat(
                cur.as_raw_fd(),
                c"leaf.txt".as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC,
                0o644,
            )
        };
        assert!(r >= 0);
        let mut f = unsafe { std::fs::File::from_raw_fd(r) };
        f.write_all(bytes).unwrap();
    }
}

#[cfg(unix)]
fn read_deep_leaf_file_fd(
    base: &Path,
    top: &str,
    depth: usize,
    leaf_name: &str,
) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let base_f = std::fs::File::open(base).ok()?;
    let c_top = std::ffi::CString::new(top).ok()?;
    let raw = unsafe {
        libc::openat(
            base_f.as_raw_fd(),
            c_top.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return None;
    }
    let mut cur = unsafe { OwnedFd::from_raw_fd(raw) };
    let d = c"d";
    for _ in 0..depth {
        let next = unsafe {
            libc::openat(
                cur.as_raw_fd(),
                d.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next < 0 {
            return None;
        }
        cur = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let c_leaf = std::ffi::CString::new(leaf_name).ok()?;
    let leaf_raw = unsafe {
        libc::openat(
            cur.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if leaf_raw < 0 {
        return None;
    }
    let mut f = unsafe { std::fs::File::from_raw_fd(leaf_raw) };
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

#[cfg(unix)]
fn overwrite_deep_leaf_file_fd(
    base: &Path,
    top: &str,
    depth: usize,
    leaf_name: &str,
    bytes: &[u8],
) {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let base_f = std::fs::File::open(base).unwrap();
    let c_top = std::ffi::CString::new(top).unwrap();
    let raw = unsafe {
        libc::openat(
            base_f.as_raw_fd(),
            c_top.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    assert!(raw >= 0);
    let mut cur = unsafe { OwnedFd::from_raw_fd(raw) };
    let d = c"d";
    for _ in 0..depth {
        let next = unsafe {
            libc::openat(
                cur.as_raw_fd(),
                d.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        assert!(next >= 0);
        cur = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let c_leaf = std::ffi::CString::new(leaf_name).unwrap();
    let leaf_raw = unsafe {
        libc::openat(
            cur.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o644,
        )
    };
    assert!(leaf_raw >= 0);
    let mut f = unsafe { std::fs::File::from_raw_fd(leaf_raw) };
    f.write_all(bytes).unwrap();
}

#[cfg(unix)]
fn list_af_rt_leftovers(parent: &Path) -> Vec<String> {
    std::fs::read_dir(parent)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains(".af-rt-"))
        .collect()
}

#[cfg(unix)]
#[test]
fn test_state_restore_deep_tree_hits_depth_cap_cleanly_without_abort() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RESTORE_BEFORE_STAGE_SWAP_HOOK.lock() {
                *g = None;
            }
            if let Ok(mut g) = RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock() {
                *g = None;
            }
        }
    }
    let _hook_guard = HookGuard;

    let root =
        PathBuf::from("/var/tmp").join(format!("af-state-restore-deep-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Case A (pre-swap-in depth cap on a 2 MiB tokio-sized thread stack):
    // Plant a 4097-level chain after capture for BOTH a filtered package (pufferpanel) and an
    // unfiltered package (auditpkg). Restore must fail in Phase 1 before RESTORE_BEFORE_STAGE_SWAP_HOOK
    // ever fires, leave live data untouched, emit a clipped actionable error, and leak zero stage dirs.
    assert_eq!(MAX_RESTORE_WALK_DEPTH, TEST_WALK_DEPTH_CAP);
    for pkg in ["pufferpanel", "auditpkg"] {
        let host = root.join(format!("case_a_{pkg}"));
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let data = host.join(format!("var/lib/{pkg}"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("database.db"), b"DB1").unwrap();
        let snap = PackageRuntimeSnapshot::capture(pkg, &[], &env_cfg, false)
            .unwrap_or_else(|e| panic!("capture {pkg} failed: {e}"));
        // `deep` is depth 1; TEST_WALK_DEPTH_CAP nested `d` dirs puts the deepest dir at 4097 (CAP+1).
        build_deep_dir_chain_fd(&data, "deep", TEST_WALK_DEPTH_CAP, true, Some(b"LIVE"));
        std::fs::write(data.join("database.db"), b"DB2").unwrap();

        let entered_phase2 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entered_cb = entered_phase2.clone();
        *RESTORE_BEFORE_STAGE_SWAP_HOOK.lock().unwrap() = Some(Box::new(move |_, _, _| {
            entered_cb.store(true, std::sync::atomic::Ordering::SeqCst);
        }));

        let (res, mut snap) = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut snap = snap;
                let res = snap.restore();
                (res, snap)
            })
            .unwrap()
            .join()
            .unwrap();
        *RESTORE_BEFORE_STAGE_SWAP_HOOK.lock().unwrap() = None;

        let err = res.expect_err("CAP+1 chain must exceed depth cap before swap-in");
        assert!(
            !entered_phase2.load(std::sync::atomic::Ordering::SeqCst),
            "{pkg}: Phase 2 swap hook must never fire on Phase 1 depth refusal (C1/C3)"
        );
        assert!(
            err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
            "{pkg}: expected maximum depth ({TEST_WALK_DEPTH_CAP}) error, got: {err}"
        );
        assert!(
            err.contains("…") && err.contains("levels)"),
            "{pkg}: expected clipped path with level count in error, got: {err}"
        );
        assert!(
            err.contains("no files were changed") && err.contains("remove or flatten"),
            "{pkg}: expected actionable Phase 1 guidance in error, got: {err}"
        );
        // Live data untouched (no swap happened).
        assert_eq!(std::fs::read(data.join("database.db")).unwrap(), b"DB2");
        assert!(data.join("deep").is_dir());
        let leftovers = list_af_rt_leftovers(data.parent().unwrap());
        assert!(
            leftovers.is_empty(),
            "{pkg}: leftover stage dirs: {leftovers:?}"
        );
        snap.preserve_on_drop = false;
        drop(snap);
    }

    // Case B (post-swap-in depth cap -> preserve-and-report on a 2 MiB thread stack):
    // Plant a CAP+1 chain right before Phase 2 swap-in (simulating a race after Phase 1),
    // and block revert move-back so retain_exclusions_fd hits the cap after swap-in and goes
    // through the preserve-and-report path keeping stage/old intact.
    {
        let host = root.join("case_b");
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let pp = host.join("var/lib/photoprism");
        std::fs::create_dir_all(pp.join("originals")).unwrap();
        std::fs::write(pp.join("settings.yml"), b"v1").unwrap();
        std::fs::write(pp.join("originals/pic.jpg"), b"PIC_V1").unwrap();
        let snap = PackageRuntimeSnapshot::capture("photoprism", &[], &env_cfg, false)
            .expect("capture photoprism");
        std::fs::write(pp.join("settings.yml"), b"v2").unwrap();
        std::fs::write(pp.join("originals/pic.jpg"), b"PIC_LIVE").unwrap();

        let pp_swap = pp.clone();
        *RESTORE_BEFORE_STAGE_SWAP_HOOK.lock().unwrap() =
            Some(Box::new(move |target_path, _, _| {
                if target_path == pp_swap {
                    build_deep_dir_chain_fd(
                        target_path,
                        "raced_deep",
                        TEST_WALK_DEPTH_CAP,
                        false,
                        None,
                    );
                }
            }));
        let pp_revert = pp.clone();
        let captured_old = std::sync::Arc::new(std::sync::Mutex::new(None::<PathBuf>));
        let captured_old_cb = captured_old.clone();
        *RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock().unwrap() =
            Some(Box::new(move |target_path, stage_dir_name, _| {
                if target_path == pp_revert {
                    let preserved = target_path
                        .parent()
                        .unwrap()
                        .join(stage_dir_name)
                        .join("old");
                    *captured_old_cb.lock().unwrap() = Some(preserved);
                    let _ = std::fs::create_dir_all(target_path);
                    let _ = std::fs::write(target_path.join("blocker"), b"busy");
                }
            }));

        let (res, mut snap) = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut snap = snap;
                let res = snap.restore();
                (res, snap)
            })
            .unwrap()
            .join()
            .unwrap();
        *RESTORE_BEFORE_STAGE_SWAP_HOOK.lock().unwrap() = None;
        *RESTORE_BEFORE_REVERT_MOVE_BACK_HOOK.lock().unwrap() = None;

        let err = res.expect_err("post-swap-in CAP+1 chain must fail cleanly via depth cap");
        let preserved_old = captured_old
            .lock()
            .unwrap()
            .clone()
            .expect("revert hook must have fired");
        assert!(
            err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
            "expected maximum depth error, got: {err}"
        );
        assert!(
            err.contains("rollback of earlier runtime swaps incomplete:"),
            "expected preserve-and-report suffix, got: {err}"
        );
        assert!(
            err.contains(&preserved_old.display().to_string()),
            "expected preserved path {} in error, got: {err}",
            preserved_old.display()
        );
        assert_eq!(
            std::fs::read(preserved_old.join("originals/pic.jpg")).unwrap(),
            b"PIC_LIVE",
            "live excluded payload must be preserved in stage/old"
        );
        snap.preserve_on_drop = false;
        drop(snap);
    }

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_depth_boundary_at_max_and_max_plus_one() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    assert_eq!(MAX_RESTORE_WALK_DEPTH, TEST_WALK_DEPTH_CAP);
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-boundary-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Deepest directory at depth == CAP (4096: top dir at depth 1 + 4095 nested `d` dirs) with
    // leaf.txt inside it: capture and restore must succeed cleanly with zero .af-rt- leftovers
    // for both filtered (pufferpanel) and unfiltered (auditpkg) packages, for both Directory
    // and Absent target cases (proves the off-by-one is fixed and 64 MiB worker thread handles
    // 4096 levels even when invoked from a 2 MiB caller thread).
    let max_nested_d = TEST_WALK_DEPTH_CAP - 1;
    for pkg in ["pufferpanel", "auditpkg"] {
        // 1. Directory target at exact MAX depth + leaf.txt
        {
            let host = root.join(format!("dir_max_{pkg}"));
            let env_cfg = crate::PackageExecutionEnv::isolated(&host);
            let data = host.join(format!("var/lib/{pkg}"));
            std::fs::create_dir_all(&data).unwrap();
            std::fs::write(data.join("database.db"), b"DB_V1").unwrap();
            build_deep_dir_chain_fd(&data, "deep", max_nested_d, false, Some(b"LEAF_V1"));

            let pkg_owned = pkg.to_string();
            let env_capture = env_cfg.clone();
            let snap = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    PackageRuntimeSnapshot::capture(&pkg_owned, &[], &env_capture, false)
                })
                .unwrap()
                .join()
                .unwrap()
                .unwrap_or_else(|e| panic!("{pkg}: capture at exact MAX depth failed: {e}"));

            std::fs::write(data.join("database.db"), b"DB_V2").unwrap();
            overwrite_deep_leaf_file_fd(&data, "deep", max_nested_d, "leaf.txt", b"LEAF_V2");

            let (res, mut snap) = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut snap = snap;
                    let res = snap.restore();
                    (res, snap)
                })
                .unwrap()
                .join()
                .unwrap();
            res.unwrap_or_else(|e| panic!("{pkg}: restore at exact MAX depth failed: {e}"));
            assert_eq!(std::fs::read(data.join("database.db")).unwrap(), b"DB_V1");
            assert_eq!(
                read_deep_leaf_file_fd(&data, "deep", max_nested_d, "leaf.txt").as_deref(),
                Some(&b"LEAF_V1"[..]),
                "{pkg}: leaf.txt inside depth-MAX directory must be restored"
            );
            let leftovers = list_af_rt_leftovers(data.parent().unwrap());
            assert!(
                leftovers.is_empty(),
                "{pkg}: Directory restore at depth MAX leaked stage dir: {leftovers:?}"
            );
            snap.preserve_on_drop = false;
            drop(snap);
        }

        // 2. Absent target at exact MAX depth + leaf.txt (fresh install rollback removes cleanly)
        {
            let host = root.join(format!("absent_max_{pkg}"));
            let env_cfg = crate::PackageExecutionEnv::isolated(&host);
            let data = host.join(format!("var/lib/{pkg}"));
            std::fs::create_dir_all(data.parent().unwrap()).unwrap();

            let snap = PackageRuntimeSnapshot::capture(pkg, &[], &env_cfg, false)
                .unwrap_or_else(|e| panic!("{pkg}: absent capture failed: {e}"));
            std::fs::create_dir_all(&data).unwrap();
            build_deep_dir_chain_fd(&data, "deep", max_nested_d, false, Some(b"NEW_LEAF"));

            let (res, mut snap) = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut snap = snap;
                    let res = snap.restore();
                    (res, snap)
                })
                .unwrap()
                .join()
                .unwrap();
            res.unwrap_or_else(|e| panic!("{pkg}: absent restore at depth MAX failed: {e}"));
            assert!(
                !data.exists(),
                "{pkg}: absent target at depth MAX must be removed on rollback"
            );
            let leftovers = list_af_rt_leftovers(data.parent().unwrap());
            assert!(
                leftovers.is_empty(),
                "{pkg}: Absent restore at depth MAX leaked stage dir: {leftovers:?}"
            );
            snap.preserve_on_drop = false;
            drop(snap);
        }

        // 2b. Absent filtered target with excluded subtree (`servers/`) at exact MAX depth:
        //     restore must succeed, retain the excluded payload at depth 4096, and leak zero stage dirs.
        if pkg == "pufferpanel" {
            let host = root.join("absent_max_pufferpanel_servers");
            let env_cfg = crate::PackageExecutionEnv::isolated(&host);
            let data = host.join("var/lib/pufferpanel");
            std::fs::create_dir_all(data.parent().unwrap()).unwrap();

            let snap = PackageRuntimeSnapshot::capture(pkg, &[], &env_cfg, false)
                .unwrap_or_else(|e| panic!("{pkg}: absent servers capture failed: {e}"));
            std::fs::create_dir_all(&data).unwrap();
            build_deep_dir_chain_fd(&data, "servers", max_nested_d, false, Some(b"SERVERS_MAX"));

            let (res, mut snap) = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut snap = snap;
                    let res = snap.restore();
                    (res, snap)
                })
                .unwrap()
                .join()
                .unwrap();
            res.unwrap_or_else(|e| {
                panic!("pufferpanel: absent excluded servers/ at exact MAX depth failed (B7): {e}")
            });
            assert_eq!(
                read_deep_leaf_file_fd(&data, "servers", max_nested_d, "leaf.txt").as_deref(),
                Some(&b"SERVERS_MAX"[..]),
                "pufferpanel: excluded servers/ payload at depth MAX must be retained"
            );
            let leftovers = list_af_rt_leftovers(data.parent().unwrap());
            assert!(
                leftovers.is_empty(),
                "pufferpanel: absent servers/ at depth MAX leaked stage dir: {leftovers:?}"
            );
            snap.preserve_on_drop = false;
            drop(snap);
        }

        // 3. Absent target at CAP+1 (fresh install rollback refuses in Phase 1)
        let absent_tops: &[&str] = if pkg == "pufferpanel" {
            // Test both non-excluded (`deep` -> absent_filtered_dir_has_user_payloads_fd)
            // and excluded (`servers` -> dir_contains_any_non_dir_fd) to kill both halves of C11.
            &["deep", "servers"]
        } else {
            &["deep"]
        };
        for top in absent_tops {
            let host = root.join(format!("absent_over_{pkg}_{top}"));
            let env_cfg = crate::PackageExecutionEnv::isolated(&host);
            let data = host.join(format!("var/lib/{pkg}"));
            std::fs::create_dir_all(data.parent().unwrap()).unwrap();

            let snap = PackageRuntimeSnapshot::capture(pkg, &[], &env_cfg, false)
                .unwrap_or_else(|e| panic!("{pkg}: absent capture ({top}) failed: {e}"));
            std::fs::create_dir_all(&data).unwrap();
            build_deep_dir_chain_fd(&data, top, TEST_WALK_DEPTH_CAP, false, Some(b"OVER"));

            let (res, mut snap) = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    let mut snap = snap;
                    let res = snap.restore();
                    (res, snap)
                })
                .unwrap()
                .join()
                .unwrap();
            let err = res.expect_err(&format!(
                "{pkg} ({top}): Absent target at CAP+1 must be refused in Phase 1 (C2/C11)"
            ));
            assert!(
                err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
                "{pkg} ({top}): expected maximum depth error, got: {err}"
            );
            assert!(
                err.contains("no files were changed"),
                "{pkg} ({top}): expected Phase 1 guidance, got: {err}"
            );
            assert!(
                data.join(top).is_dir(),
                "{pkg} ({top}): refused Absent target must remain intact on disk"
            );
            let leftovers = list_af_rt_leftovers(data.parent().unwrap());
            assert!(
                leftovers.is_empty(),
                "{pkg} ({top}): refused Absent restore leaked stage dir: {leftovers:?}"
            );
            snap.preserve_on_drop = false;
            drop(snap);
        }
    }

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_capture_and_walkers_refuse_depth_over_max() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    assert_eq!(MAX_RESTORE_WALK_DEPTH, TEST_WALK_DEPTH_CAP);
    let root = PathBuf::from("/var/tmp")
        .join(format!("af-state-restore-walkers-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let host = root.join("host");
    let env_cfg = crate::PackageExecutionEnv::isolated(&host);
    let data = host.join("var/lib/auditpkg");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("state.db"), b"STATE").unwrap();
    // `deep` at depth 1 + TEST_WALK_DEPTH_CAP nested `d` dirs -> deepest dir at 4097 (CAP+1).
    build_deep_dir_chain_fd(&data, "deep", TEST_WALK_DEPTH_CAP, false, Some(b"DEEP"));

    // 1. Production PackageRuntimeSnapshot::capture on a 2 MiB caller thread refuses cleanly.
    let env_capture = env_cfg.clone();
    let cap_err = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || PackageRuntimeSnapshot::capture("auditpkg", &[], &env_capture, false))
        .unwrap()
        .join()
        .unwrap()
        .expect_err("capture of CAP+1 tree must fail cleanly");
    assert!(
        cap_err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
        "expected maximum depth error on capture, got: {cap_err}"
    );
    assert!(
        cap_err.contains("the update was not started") && cap_err.contains("…"),
        "expected clipped capture error guidance, got: {cap_err}"
    );

    // 2. Direct preflight_runtime_snapshot unit check (independent of copy_dir_recursive_at).
    let staging = root.join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let data_pf = data.clone();
    let host_pf = host.clone();
    let staging_pf = staging.clone();
    let pf_err = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            preflight_runtime_snapshot(
                "auditpkg",
                Some(&host_pf),
                &staging_pf,
                &[(data_pf, RuntimeTargetKind::Directory)],
            )
        })
        .unwrap()
        .join()
        .unwrap()
        .expect_err("preflight_runtime_snapshot must refuse CAP+1 tree (C7)");
    assert!(
        pf_err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
        "expected preflight depth cap error, got: {pf_err}"
    );

    // 3. Direct copy_dir_recursive_at unit check (independent of preflight_runtime_snapshot).
    let copy_dst = root.join("copy_dst");
    std::fs::create_dir_all(&copy_dst).unwrap();
    let data_cp = data.clone();
    let copy_dst_cp = copy_dst.clone();
    let cp_err = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let dst_parent = std::fs::File::open(&copy_dst_cp).unwrap();
            copy_dir_recursive_at(
                &data_cp,
                dst_parent.as_raw_fd(),
                OsStr::new("copied"),
                &data_cp,
                None,
                RuntimeFilter::None,
                None,
                true,
                0,
            )
        })
        .unwrap()
        .join()
        .unwrap()
        .expect_err("copy_dir_recursive_at must refuse CAP+1 tree (C6)");
    assert!(
        cp_err.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
        "expected copy_dir_recursive_at depth cap error, got: {cp_err}"
    );

    // 4. Direct rmtree_at unit check (independent of Phase 1 pre-check).
    let data_rm = data.clone();
    let rm_err = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let parent_f = std::fs::File::open(data_rm.parent().unwrap()).unwrap();
            rmtree_at(parent_f.as_raw_fd(), OsStr::new("auditpkg"), None, 0)
        })
        .unwrap()
        .join()
        .unwrap()
        .expect_err("rmtree_at must refuse CAP+1 tree (C4)");
    let rm_msg = rm_err.to_string();
    assert!(
        rm_msg.contains(&format!("maximum depth ({TEST_WALK_DEPTH_CAP})")),
        "expected rmtree_at depth cap error, got: {rm_msg}"
    );
    assert!(
        data.join("deep").is_dir(),
        "rmtree_at refusal must not delete the deep chain"
    );

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_long_path_embedded_receipt_roundtrips() {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-longname-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 16 levels of 255-byte names exceed PATH_MAX (4096 bytes) even at shallow depth.
    // Checks both filtered and unfiltered packages.
    const LEVELS: usize = 16;
    const NAME_LEN: usize = 255;
    let dir_name = std::ffi::CString::new("x".repeat(NAME_LEN)).unwrap();

    for pkg in ["pufferpanel", "auditpkg"] {
        let host = root.join(format!("host_{pkg}"));
        let env_cfg = crate::PackageExecutionEnv::isolated(&host);
        let data = host.join(format!("var/lib/{pkg}"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("database.db"), b"DB1").unwrap();

        let open_chain = |create: bool| -> OwnedFd {
            let base_f = std::fs::File::open(&data).unwrap();
            let dup = unsafe { libc::dup(base_f.as_raw_fd()) };
            assert!(dup >= 0);
            let mut cur = unsafe { OwnedFd::from_raw_fd(dup) };
            for _ in 0..LEVELS {
                if create {
                    assert_eq!(
                        unsafe { libc::mkdirat(cur.as_raw_fd(), dir_name.as_ptr(), 0o755) },
                        0
                    );
                }
                let raw = unsafe {
                    libc::openat(
                        cur.as_raw_fd(),
                        dir_name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                assert!(raw >= 0);
                cur = unsafe { OwnedFd::from_raw_fd(raw) };
            }
            cur
        };
        let write_at = |dir: &OwnedFd, f: &std::ffi::CStr, body: &[u8]| {
            let r = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    f.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_TRUNC
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o644,
                )
            };
            assert!(r >= 0);
            assert_eq!(
                unsafe { libc::write(r, body.as_ptr().cast(), body.len()) },
                body.len() as isize
            );
            unsafe { libc::close(r) };
        };
        let read_at = |dir: &OwnedFd, f: &std::ffi::CStr| -> Vec<u8> {
            let r = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    f.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            assert!(r >= 0);
            let mut buf = [0u8; 256];
            let n = unsafe { libc::read(r, buf.as_mut_ptr().cast(), buf.len()) };
            unsafe { libc::close(r) };
            assert!(n >= 0);
            buf[..n as usize].to_vec()
        };

        {
            let bottom = open_chain(true);
            write_at(&bottom, c".af-version", b"1.0.0\n");
            write_at(&bottom, c"leaf.txt", b"LEAF_V1");
        }
        let path_len = data.as_os_str().len() + LEVELS * (NAME_LEN + 1) + "/.af-version".len();
        assert!(
            path_len > 4096,
            "fixture receipt path must exceed PATH_MAX (got {path_len})"
        );

        let pkg_owned = pkg.to_string();
        let env_cap = env_cfg.clone();
        let snap = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || PackageRuntimeSnapshot::capture(&pkg_owned, &[], &env_cap, false))
            .unwrap()
            .join()
            .unwrap()
            .unwrap_or_else(|e| panic!("{pkg}: capture past PATH_MAX failed: {e}"));
        assert_eq!(
            snap.embedded_receipts.len(),
            1,
            "{pkg}: expected embedded receipt past PATH_MAX"
        );

        std::fs::write(data.join("database.db"), b"DB2").unwrap();
        {
            let bottom = open_chain(false);
            write_at(&bottom, c".af-version", b"0.0.0-mutated\n");
            write_at(&bottom, c"leaf.txt", b"LEAF_V2");
        }

        let (res, mut snap) = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut snap = snap;
                let res = snap.restore();
                (res, snap)
            })
            .unwrap()
            .join()
            .unwrap();
        res.unwrap_or_else(|e| panic!("{pkg}: restore past PATH_MAX failed: {e}"));

        assert_eq!(std::fs::read(data.join("database.db")).unwrap(), b"DB1");
        {
            let bottom = open_chain(false);
            assert_eq!(
                read_at(&bottom, c".af-version"),
                b"1.0.0\n",
                "{pkg}: embedded receipt past PATH_MAX must be restored"
            );
            assert_eq!(
                read_at(&bottom, c"leaf.txt"),
                b"LEAF_V1",
                "{pkg}: leaf.txt past PATH_MAX must be restored"
            );
        }
        let leftovers = list_af_rt_leftovers(data.parent().unwrap());
        assert!(
            leftovers.is_empty(),
            "{pkg}: long-path restore leaked stage dirs: {leftovers:?}"
        );
        snap.preserve_on_drop = false;
        let backup_root = snap.backup_root.clone();
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || drop(snap))
            .unwrap()
            .join()
            .unwrap();
        assert!(
            !backup_root.exists(),
            "{pkg}: backup_root must be removed on drop"
        );
    }

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_force_remove_backup_tree_iterative_symlink_safe() {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    // Fallback removal with a chain of 64 levels.
    // Kills F1 (follows symlinked dirs), F2 (never grants owner rwx), F3 (leaves dirs behind).
    const DEPTH: usize = 64;
    let root = PathBuf::from("/var/tmp")
        .join(format!("af-state-restore-forcerm-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let outside = root.join("outside");
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    std::fs::write(outside.join("keep.txt"), b"KEEP").unwrap();
    std::fs::write(outside.join("sub/keep2.txt"), b"KEEP2").unwrap();
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).unwrap();

    let victim = root.join("victim");
    std::fs::create_dir_all(victim.join("top")).unwrap();
    std::os::unix::fs::symlink(&outside, victim.join("top/link_dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("keep.txt"), victim.join("top/link_file")).unwrap();
    build_deep_dir_chain_fd(&victim.join("top"), "deep", DEPTH, true, Some(b"VICTIM"));

    {
        let f = std::fs::File::open(victim.join("top/deep")).unwrap();
        let dup = unsafe { libc::dup(f.as_raw_fd()) };
        assert!(dup >= 0);
        let mut cur = unsafe { OwnedFd::from_raw_fd(dup) };
        for _ in 0..(DEPTH / 2) {
            let raw = unsafe {
                libc::openat(
                    cur.as_raw_fd(),
                    c"d".as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                )
            };
            assert!(raw >= 0);
            cur = unsafe { OwnedFd::from_raw_fd(raw) };
        }
        let tgt = std::ffi::CString::new(outside.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::symlinkat(tgt.as_ptr(), cur.as_raw_fd(), c"deep_link".as_ptr()) },
            0
        );
        assert_eq!(unsafe { libc::fchmod(cur.as_raw_fd(), 0o500) }, 0);
    }
    // 0000 on top/deep forces permission recovery without following symlinks.
    std::fs::set_permissions(
        victim.join("top/deep"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();

    let victim_clone = victim.clone();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || force_remove_backup_tree(&victim_clone))
        .unwrap()
        .join()
        .expect("iterative force_remove_backup_tree must not overflow 128 KiB stack");

    assert!(
        std::fs::symlink_metadata(&victim).is_err(),
        "victim tree must be completely removed (F2/F3)"
    );
    assert_eq!(
        std::fs::read(outside.join("keep.txt")).unwrap(),
        b"KEEP",
        "force_remove_backup_tree must never delete outside symlink target (F1)"
    );
    assert_eq!(
        std::fs::read(outside.join("sub/keep2.txt")).unwrap(),
        b"KEEP2",
        "force_remove_backup_tree must never recurse into symlinked dir (F1)"
    );
    assert_eq!(
        std::fs::metadata(&outside).unwrap().permissions().mode() & 0o7777,
        0o755
    );

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_run_on_snapshot_stack_maps_panic_to_error() {
    // Kills W4: a panic inside the 64 MiB worker thread becomes Err rather than unwinding into caller.
    let res: Result<(), String> = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            run_on_snapshot_stack("test-panic", || -> Result<(), String> {
                panic!("simulated worker panic")
            })
        })
        .unwrap()
        .join()
        .expect("caller thread must not panic when worker panics (W4)");
    let err = res.expect_err("panicking worker closure must return Err");
    assert!(
        err.contains("test-panic worker thread panicked"),
        "unexpected worker panic error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn test_state_restore_symlink_target_256_bytes_roundtrips() {
    use std::os::unix::fs::PermissionsExt;

    // Kills K3: readlinkat_fd must grow its initial 256-byte buffer whenever n >= buf.len()
    // so both an exact 256-byte target and a longer 300-byte target round-trip without truncation.
    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-symlink256-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env_cfg = crate::PackageExecutionEnv::isolated(&root);
    let data = root.join("var/lib/auditpkg");
    std::fs::create_dir_all(&data).unwrap();
    let target_256 = "a".repeat(256);
    let target_300 = format!("{}/{}", "b".repeat(149), "c".repeat(150));
    assert_eq!(target_256.len(), 256);
    assert_eq!(target_300.len(), 300);

    std::os::unix::fs::symlink(&target_256, data.join("link_256")).unwrap();
    std::os::unix::fs::symlink(&target_300, data.join("link_300")).unwrap();

    let mut snap = PackageRuntimeSnapshot::capture("auditpkg", &[], &env_cfg, false)
        .expect("capture symlinks");
    std::fs::remove_file(data.join("link_256")).unwrap();
    std::fs::remove_file(data.join("link_300")).unwrap();
    std::os::unix::fs::symlink("short", data.join("link_256")).unwrap();

    snap.restore().expect("restore symlinks");
    assert_eq!(
        std::fs::read_link(data.join("link_256"))
            .unwrap()
            .to_string_lossy(),
        target_256,
        "256-byte symlink target must round-trip cleanly"
    );
    assert_eq!(
        std::fs::read_link(data.join("link_300"))
            .unwrap()
            .to_string_lossy(),
        target_300,
        "300-byte symlink target must not be truncated at 256 bytes (K3)"
    );

    snap.preserve_on_drop = false;
    drop(snap);
    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_embedded_receipt_restore_refuses_symlinked_ancestor() {
    use super::super::receipt_snapshots::{restore_embedded_receipts, FileSnapshot};

    // The stepwise O_NOFOLLOW open is the only ancestor guard embedded receipts have. Without it a
    // symlink inside the restored tree redirects a root write or unlink outside the app directory.
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-rcptlink-{}",
        uuid::Uuid::new_v4()
    ));
    let outside = root.join("outside/a");
    let real = root.join("real");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    let outside_receipt = outside.join(".af-version");
    std::fs::write(&outside_receipt, b"OUTSIDE\n").unwrap();

    // Read real state so ownership and mode match what this (unprivileged) test may set.
    let source = root.join("source");
    std::fs::write(&source, b"EVIL\n").unwrap();
    let state =
        super::super::receipt_snapshots::read_file_entry_bounded_nofollow(&source, 1024).unwrap();
    assert!(state.is_some());

    // Control: the same state restores through a real directory.
    std::fs::create_dir_all(real.join("plain")).unwrap();
    let plain = real.join("plain/.af-version");
    restore_embedded_receipts(&[FileSnapshot {
        path: plain.clone(),
        state: state.clone(),
    }])
    .expect("restore through a real directory");
    assert_eq!(std::fs::read(&plain).unwrap(), b"EVIL\n");

    std::os::unix::fs::symlink(&outside, real.join("a")).unwrap();
    for (label, state) in [("write", state), ("unlink", None)] {
        let res = restore_embedded_receipts(&[FileSnapshot {
            path: real.join("a/.af-version"),
            state,
        }]);
        assert!(res.is_err(), "{label}: symlinked ancestor must be refused");
        assert_eq!(
            std::fs::read(&outside_receipt).unwrap(),
            b"OUTSIDE\n",
            "{label}: the receipt outside the tree must be untouched"
        );
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            1,
            "{label}: nothing may be created outside the tree"
        );
    }

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_force_remove_backup_tree_deep_chain_and_unreadable_root() {
    use std::os::unix::fs::PermissionsExt;

    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-forcerm2-{}",
        uuid::Uuid::new_v4()
    ));
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"KEEP").unwrap();

    // The walker holds one descriptor per level; this lifts the soft limit as capture does.
    run_on_snapshot_stack("lift-nofile", || Ok::<(), String>(())).unwrap();

    // A recursive removal (std::fs::remove_dir_all) overflows this stack at 4096 levels.
    let deep = root.join("deep_victim");
    std::fs::create_dir_all(&deep).unwrap();
    build_deep_dir_chain_fd(&deep, "deep", 4096, false, Some(b"VICTIM"));
    let deep_clone = deep.clone();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || force_remove_backup_tree(&deep_clone))
        .unwrap()
        .join()
        .unwrap();
    assert!(
        std::fs::symlink_metadata(&deep).is_err(),
        "4096-level tree must be removed"
    );

    // An unreadable root itself, not just an unreadable child, must be recovered.
    let locked = root.join("locked_victim");
    std::fs::create_dir_all(locked.join("sub")).unwrap();
    std::fs::write(locked.join("sub/file.txt"), b"VICTIM").unwrap();
    std::os::unix::fs::symlink(&outside, locked.join("link")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    force_remove_backup_tree(&locked);
    assert!(
        std::fs::symlink_metadata(&locked).is_err(),
        "tree with a 0000 root must be removed"
    );
    assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"KEEP");

    cleanup_deep_test_root(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_absent_filtered_calibre_and_media_server_is_dir() {
    use std::os::unix::fs::MetadataExt;

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-absent-filter-{}",
        uuid::Uuid::new_v4()
    ));

    // Part 1: calibreweb absent snapshot retains excluded book payload with same inode and drops metadata.db.
    {
        let case = root.join("calibre");
        let env = crate::PackageExecutionEnv {
            fs_root: Some(case.join("host")),
            temp_dir: case.join("staging"),
            recovery_root: Some(case.join("recovery")),
            ..Default::default()
        };
        let live = env
            .fs_root
            .as_ref()
            .unwrap()
            .join("var/lib/calibre-library");
        std::fs::create_dir_all(live.parent().unwrap()).unwrap();
        let mut snap = PackageRuntimeSnapshot::capture("calibreweb", &[], &env, false)
            .expect("capture absent calibre-library");

        let book = live.join("Author/Book/book.epub");
        std::fs::create_dir_all(book.parent().unwrap()).unwrap();
        std::fs::write(&book, b"PRECIOUS_BOOK").unwrap();
        let book_ino = std::fs::symlink_metadata(&book).unwrap().ino();
        let db = live.join("metadata.db");
        std::fs::write(&db, b"TRANSIENT_DB").unwrap();

        snap.restore().expect("restore absent calibre-library");

        assert_eq!(std::fs::read(&book).unwrap(), b"PRECIOUS_BOOK");
        assert_eq!(
            std::fs::symlink_metadata(&book).unwrap().ino(),
            book_ino,
            "excluded calibre payload must be retained in place by rename"
        );
        assert!(
            std::fs::symlink_metadata(&db).is_err(),
            "non-excluded metadata.db must be removed on absent-snapshot restore"
        );
        for ent in std::fs::read_dir(live.parent().unwrap()).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(".af-rt-"),
                "unexpected runtime restore leftover: {name}"
            );
        }
    }

    // Part 2: jellyfin absent snapshot with regular file named "metadata" removes the whole directory
    // because MediaServer excludes only directories, never regular files.
    {
        let case = root.join("jellyfin");
        let env = crate::PackageExecutionEnv {
            fs_root: Some(case.join("host")),
            temp_dir: case.join("staging"),
            recovery_root: Some(case.join("recovery")),
            ..Default::default()
        };
        let live = env.fs_root.as_ref().unwrap().join("var/lib/jellyfin");
        std::fs::create_dir_all(live.parent().unwrap()).unwrap();
        let mut snap = PackageRuntimeSnapshot::capture("jellyfin", &[], &env, false)
            .expect("capture absent jellyfin");

        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("metadata"), b"REGULAR_FILE_NOT_DIR").unwrap();

        snap.restore().expect("restore absent jellyfin");

        assert!(
            std::fs::symlink_metadata(&live).is_err(),
            "jellyfin directory with regular file 'metadata' must be completely removed"
        );
        for ent in std::fs::read_dir(live.parent().unwrap()).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(".af-rt-"),
                "unexpected runtime restore leftover: {name}"
            );
        }
    }

    cleanup_deep_test_root(&root);
}

/// NFS can answer ENOENT for a rename it carried out. No such answer may drop live data.
#[cfg(unix)]
#[test]
fn test_state_restore_rename_that_reports_an_error_but_happened_keeps_payloads() {
    use std::os::unix::fs::MetadataExt;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Want {
        Restored,
        Untouched,
        KeptInStage,
    }

    let _env_guard = crate::ENV_TEST_MUTEX.blocking_lock();
    struct HookGuard;
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = RENAME_FAULT_HOOK.lock() {
                *g = None;
            }
            if let Ok(mut g) = STALE_LOOKUPS.lock() {
                g.clear();
            }
        }
    }
    let _hook_guard = HookGuard;
    let root = PathBuf::from("/var/tmp").join(format!(
        "af-state-restore-rename-fault-{}",
        uuid::Uuid::new_v4()
    ));

    // A filesystem may also go on showing the old state for a moment, at either end or both.
    // (destination name, result when the move can be confirmed, result when it cannot)
    for (dst, confirmed, unclear) in [
        ("cache", Want::Restored, Want::Untouched),
        ("old", Want::Restored, Want::KeptInStage),
        ("jellyfin", Want::Restored, Want::KeptInStage),
    ] {
        for errno in [libc::EIO, libc::ENOENT] {
            for (stale_source, stale_destination, want) in [
                (false, false, confirmed),
                (true, false, unclear),
                (false, true, unclear),
                (true, true, unclear),
            ] {
                let label = format!("{dst}-{errno}-{stale_source}-{stale_destination}");
                let host = root.join(&label);
                let live = host.join("var/lib/jellyfin");
                std::fs::create_dir_all(live.join("cache")).unwrap();
                std::fs::create_dir_all(live.join("data")).unwrap();
                std::fs::write(live.join("cache/c.bin"), b"live-cache").unwrap();
                std::fs::write(live.join("data/jellyfin.db"), b"old-db").unwrap();
                let inode = std::fs::metadata(live.join("cache/c.bin")).unwrap().ino();
                let env_cfg = crate::PackageExecutionEnv::isolated(&host);
                let mut snap =
                    PackageRuntimeSnapshot::capture("jellyfin", &[], &env_cfg, false).unwrap();
                std::fs::write(live.join("data/jellyfin.db"), b"new-db").unwrap();

                let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let fired_flag = fired.clone();
                let lib_dir = host.join("var/lib");
                *RENAME_FAULT_HOOK.lock().unwrap() = Some(Box::new(move |dir_fd, name| {
                    let dir = std::fs::read_link(format!("/proc/self/fd/{dir_fd}")).ok()?;
                    let hit = name == OsStr::new(dst)
                        && dir.starts_with(&lib_dir)
                        && !fired_flag.swap(true, std::sync::atomic::Ordering::SeqCst);
                    hit.then_some(RenameFault {
                        errno,
                        stale_source,
                        stale_destination,
                    })
                }));
                let result = snap.restore();
                *RENAME_FAULT_HOOK.lock().unwrap() = None;
                STALE_LOOKUPS.lock().unwrap().clear();
                assert!(
                    fired.load(std::sync::atomic::Ordering::SeqCst),
                    "{label}: fault never fired"
                );

                assert_eq!(
                    result.is_ok(),
                    want == Want::Restored,
                    "{label}: {result:?}"
                );
                let stages: Vec<PathBuf> = std::fs::read_dir(host.join("var/lib"))
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .filter(|p| p.file_name() != Some(OsStr::new("jellyfin")))
                    .collect();
                let holder = if want == Want::KeptInStage {
                    assert_eq!(stages.len(), 1, "{label}: {stages:?}");
                    let old = stages[0].join("old");
                    let err = result.unwrap_err();
                    assert!(err.contains(&old.display().to_string()), "{label}: {err}");
                    old
                } else {
                    assert!(stages.is_empty(), "{label}: {stages:?}");
                    live.clone()
                };
                assert_eq!(
                    std::fs::metadata(holder.join("cache/c.bin")).unwrap().ino(),
                    inode,
                    "{label}"
                );
                let db = std::fs::read(holder.join("data/jellyfin.db")).unwrap();
                let expected: &[u8] = if want == Want::Restored {
                    b"old-db"
                } else {
                    b"new-db"
                };
                assert_eq!(db, expected, "{label}");
                snap.preserve_on_drop = false;
            }
        }
    }
    cleanup_deep_test_root(&root);
}

/// Declarative recipe steps are stopped with SIGTERM first. Installer scripts are killed at once
/// on cancel; `test_killed_restore_is_reported_and_left_alone` covers what happens then.
#[cfg(unix)]
#[tokio::test]
async fn test_state_restore_terminate_child_process_group_completes_critical_section() {
    use std::os::unix::fs::MetadataExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let _env_guard = crate::ENV_TEST_MUTEX.lock().await;
    let root = PathBuf::from("/var/tmp")
        .join(format!("af-state-restore-term-pg-{}", uuid::Uuid::new_v4()));
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let config_db_sh = repo_root.join("packages/lib/config_database.sh");
    let state_dl_sh = repo_root.join("packages/lib/state_restore.sh");

    let live = root.join("var/lib/jellyfin");
    std::fs::create_dir_all(live.join("data")).unwrap();
    std::fs::create_dir_all(live.join("cache")).unwrap();
    std::fs::write(live.join("data/jellyfin.db"), b"mutated-live-db\n").unwrap();
    let cache_file = live.join("cache/blob.bin");
    std::fs::write(&cache_file, b"live-cache-payload\n").unwrap();
    let cache_ino = std::fs::symlink_metadata(&cache_file).unwrap().ino();

    let backup = root.join("backup/state/0");
    std::fs::create_dir_all(backup.join("data")).unwrap();
    std::fs::write(backup.join("data/jellyfin.db"), b"original-backup-db\n").unwrap();
    std::fs::write(root.join("backup/state/0.af-filtered"), b"media-server\n").unwrap();

    let ready_file = root.join("in_critical_section.ready");
    let script_path = root.join("run_restore.sh");
    let script = format!(
        "set -euo pipefail\n\
         print_warn() {{ printf '[WARN] %s\\n' \"$*\" >&2; }}\n\
         print_error() {{ printf '[ERROR] %s\\n' \"$*\" >&2; }}\n\
         source {:?}\n\
         source {:?}\n\
         trap - EXIT INT TERM\n\
         safe_restore_path_from_backup \"$1\" \"$2\"\n",
        config_db_sh.display().to_string(),
        state_dl_sh.display().to_string(),
    );
    std::fs::write(&script_path, script).unwrap();

    let mut cmd = tokio::process::Command::new("bash");
    cmd.arg(&script_path)
        .arg(&backup)
        .arg(&live)
        .env("TEST_ROOT", &root)
        .env(
            "AF_TEST_RESTORE_PAUSE_AT",
            format!("after_previous:{}:300", ready_file.display()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn().expect("spawn bash restore helper");

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while !ready_file.exists() {
        assert!(
            Instant::now() < wait_deadline,
            "bash restore helper never reached after_previous pause point"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let term_started = Instant::now();
    crate::terminate_child_process_group(&mut child).await;
    let term_elapsed = term_started.elapsed();
    assert!(
        term_elapsed < Duration::from_millis(2000),
        "bash should finish critical section and exit on SIGTERM before 2.5s SIGKILL grace ({term_elapsed:?})"
    );

    assert_eq!(
        std::fs::read(live.join("data/jellyfin.db")).unwrap(),
        b"original-backup-db\n",
        "restore must finish swapping backup into target despite process-group SIGTERM"
    );
    assert_eq!(
        std::fs::read(&cache_file).unwrap(),
        b"live-cache-payload\n",
        "excluded cache payload must survive process-group SIGTERM"
    );
    assert_eq!(
        std::fs::symlink_metadata(&cache_file).unwrap().ino(),
        cache_ino,
        "excluded cache payload must retain its original inode"
    );
    for ent in std::fs::read_dir(live.parent().unwrap()).unwrap().flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.starts_with(".jellyfin.af-restore.") {
            assert!(
                !ent.path().join("RECOVERY").exists(),
                "RECOVERY note must be removed once swap and retain finish: {}",
                ent.path().display()
            );
        }
    }

    cleanup_deep_test_root(&root);
}
