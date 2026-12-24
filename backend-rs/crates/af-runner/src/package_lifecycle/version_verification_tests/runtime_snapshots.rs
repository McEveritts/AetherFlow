use super::*;
#[cfg(unix)]
use crate::package_lifecycle::runtime_snapshot::{
    create_private_stage_dir, fchownat_nofollow, open_dir_chain_nofollow, rmtree_at,
    RESTORE_BEFORE_STAGE_SWAP_HOOK,
};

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

    // 4. A crash unwinds through the snapshot, which is then the only way back.
    let snap_crash = PackageRuntimeSnapshot::capture("sonarr", &[], &env_cfg, false)
        .expect("fourth capture should succeed");
    let crash_backup = snap_crash.backup_root.clone();
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _snapshot = snap_crash;
        panic!("injected crash");
    }));
    assert!(crashed.is_err());
    assert!(crash_backup.is_dir(), "a crash must keep the snapshot");
    assert_eq!(
        preserved_backup.parent(),
        Some(expected_recovery_root.as_path())
    );

    force_remove_backup_tree(&root);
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

    // Opening a symlink pointing to a live target with O_NOFOLLOW must fail with ELOOP.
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
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep");

    force_remove_backup_tree(&root);
}

#[cfg(unix)]
#[test]
fn test_state_restore_rmtree_refuses_mount_crossing() {
    use std::ffi::OsStr;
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
                "package_lifecycle::version_verification_tests::runtime_snapshots::test_state_restore_rmtree_refuses_mount_crossing",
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

    let (sname, sfd, sdev, _sino) =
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

    let err = rmtree_at(sfd.as_raw_fd(), OsStr::new("old"), Some(sdev), 0)
        .expect_err("rmtree_at must refuse crossing into a mounted filesystem");
    assert_eq!(err.raw_os_error(), Some(libc::EXDEV));
    assert_eq!(
        std::fs::read(mnt.join("precious")).unwrap(),
        b"ON-OTHER-FS",
        "cleanup crossed into a mounted filesystem"
    );

    unsafe { libc::umount2(c_mnt.as_ptr(), libc::MNT_DETACH) };
    drop(sfd);
    force_remove_backup_tree(&root);
}
