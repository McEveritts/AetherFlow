use super::*;

#[test]
fn test_purge_is_explicit_per_request_and_never_inherited() {
    let request = |action: &str, delete_data: bool| PackageRunnerRequest {
        action: action.to_string(),
        package_id: "sonarr".to_string(),
        script_name: "removepackage-sonarr".to_string(),
        lifecycle_job_id: String::new(),
        app_port: 0,
        delete_data,
        ..Default::default()
    };
    assert!(!package_request_deletes_data(&request("remove", false)));
    assert!(package_request_deletes_data(&request("remove", true)));
    assert!(!package_request_deletes_data(&request("install", true)));
    assert!(!package_request_deletes_data(&request("update", true)));

    // Ordinary removal explicitly overrides any DELETE_DATA the runner
    // daemon itself may carry in its environment.
    let env = legacy_env(&request("remove", false));
    assert_eq!(env.get("DELETE_DATA"), Some(&Some("false".to_string())));
    assert_eq!(
        env.get("AF_PACKAGE_ACTION"),
        Some(&Some("remove".to_string()))
    );
    assert_eq!(
        env.get("AF_KEEP_EXISTING_SECRETS"),
        Some(&Some("0".to_string()))
    );
    assert_eq!(env.get("AF_CONFIG_PASS"), Some(&None));
    assert_eq!(env.get("AF_CONFIG_USER"), Some(&None));
    assert_eq!(env.get("AF_APP_PORT"), Some(&None));
    let env = legacy_env(&request("remove", true));
    assert_eq!(env.get("DELETE_DATA"), Some(&Some("true".to_string())));
    let mut update = request("update", true);
    update.app_port = 18989;
    let env = legacy_env(&update);
    assert_eq!(env.get("DELETE_DATA"), Some(&Some("false".to_string())));
    assert_eq!(
        env.get("AF_KEEP_EXISTING_SECRETS"),
        Some(&Some("1".to_string()))
    );
    assert_eq!(env.get("AF_CONFIG_PASS"), Some(&None));
    assert_eq!(env.get("AF_CONFIG_USER"), Some(&None));
    assert_eq!(env.get("AF_APP_PORT"), Some(&Some("18989".to_string())));
    assert_eq!(
        env.get("AETHERFLOW_APP_PORT"),
        Some(&Some("18989".to_string()))
    );

    let reinstall = request("reinstall", false);
    let env = legacy_env(&reinstall);
    assert_eq!(
        env.get("AF_KEEP_EXISTING_SECRETS"),
        Some(&Some("1".to_string()))
    );

    let install = request("install", false);
    let env = legacy_env(&install);
    assert_eq!(
        env.get("AF_KEEP_EXISTING_SECRETS"),
        Some(&Some("0".to_string()))
    );
    assert_eq!(env.get("AF_CONFIG_PASS"), Some(&None));
    assert_eq!(env.get("AF_CONFIG_USER"), Some(&None));

    // Wire compatibility: older clients omit the field and get retention.
    let legacy: PackageRunnerRequest = serde_json::from_str(
        r#"{"action":"remove","package_id":"sonarr","script_name":"removepackage-sonarr"}"#,
    )
    .unwrap();
    assert!(!legacy.delete_data);
    assert!(!serde_json::to_string(&request("remove", false))
        .unwrap()
        .contains("delete_data"));
}

#[test]
fn test_atomic_writes_and_journal_backups_are_exclusive() {
    let root = create_isolated_test_dir("exclusive-files");
    let target = root.join("settings");
    write_file_atomic_with_mode(&target, b"original", 0o600).unwrap();
    assert!(open_new_private_file(&target, 0o600).is_err());
    let planted_backup = root.join("settings.bak-af");
    let unrelated = root.join("unrelated");
    fs::write(&unrelated, b"unrelated").unwrap();
    fs::hard_link(&unrelated, &planted_backup).unwrap();
    let mut journal = RollbackJournal::new(Some(root.clone()));
    journal.stage_file_mutation(&target).unwrap();
    assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated");
    match &journal.entries[0] {
        RollbackEntry::RestorableFile { backup, .. } => {
            assert_ne!(backup, &planted_backup);
            assert_eq!(fs::read(backup).unwrap(), b"original");
        }
        other => panic!("unexpected rollback entry: {:?}", other),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(journal
        .stage_file_mutation(&root.with_extension("outside"))
        .is_err());
    journal.commit();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn test_a_folder_exchanged_during_a_change_is_not_followed() {
    let root = create_isolated_test_dir("exchanged-folder");
    let (folder, moved, other) = (root.join("configs"), root.join("moved"), root.join("other"));
    for dir in [&folder, &other] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("app.conf"), b"before").unwrap();
    }
    let pinned = PinnedPath::new(&folder.join("app.conf")).unwrap();
    let mut journal = RollbackJournal::new(Some(root.clone()));
    journal
        .stage_file_mutation(&folder.join("app.conf"))
        .unwrap();
    fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&other, &folder).unwrap();

    fs::write(&pinned.path, b"after").unwrap();
    assert_eq!(fs::read(moved.join("app.conf")).unwrap(), b"after");
    assert_eq!(fs::read(other.join("app.conf")).unwrap(), b"before");

    // Neither writing by name nor undoing the change goes through the link.
    assert!(open_app_file(&folder.join("app.conf")).is_err());
    let notes = journal.rollback(&MockCommandRunner::default()).await;
    assert!(notes.iter().any(|note| note.contains("skipped unsafe")));
    assert_eq!(fs::read(other.join("app.conf")).unwrap(), b"before");
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn test_rollback_says_when_a_created_file_could_not_be_removed() {
    let root = create_isolated_test_dir("created-file-stays");
    let target = root.join("app.conf");
    let mut journal = RollbackJournal::new(Some(root.clone()));
    journal.stage_file_mutation(&target).unwrap();
    // Removing a file fails on a folder, for root too.
    fs::create_dir(&target).unwrap();

    let notes = journal.rollback(&MockCommandRunner::default()).await;
    assert!(notes
        .iter()
        .any(|note| note.contains("failed to remove newly created file")));
    assert!(!notes.iter().any(|note| note.starts_with("removed")));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn test_isolated_root_checks_ancestors_above_root() {
    let root = create_isolated_test_dir("root-ancestors");
    let actual = root.join("actual");
    fs::create_dir_all(actual.join("nested")).unwrap();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&actual, &alias).unwrap();
    let bound = alias.join("nested");
    assert!(matches!(
        validate_filesystem_path(&bound.join("settings"), Some(&bound)),
        Err(PackageExecutorError::SecurityViolation(_))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_security_boundary_rejects_traversal_and_forbidden_paths() {
    assert!(validate_managed_path("/etc/fail2ban/jail.local").is_ok());
    assert!(validate_managed_path("/var/lib/threadfin/conf").is_ok());
    assert!(validate_managed_path("/install/.fail2ban.lock").is_ok());
    assert!(validate_managed_path("/var/lib/quassel/quasselCert.pem").is_ok());
    assert!(validate_managed_path("/etc/default/quasselcore").is_ok());

    // Reject relative paths, parent traversal, and root/critical/shared files
    assert!(validate_managed_path("etc/fail2ban").is_err());
    assert!(validate_managed_path("/etc/fail2ban/../../etc/shadow").is_err());
    assert!(validate_managed_path("/etc/passwd").is_err());
    assert!(validate_managed_path("/etc/shadow").is_err());
    assert!(validate_managed_path("/etc").is_err());
    assert!(validate_managed_path("/etc/default").is_err());
    assert!(validate_managed_path("/usr/local/bin").is_err());
    assert!(validate_managed_path("/").is_err());
    assert!(validate_managed_path("/home/user/.bashrc").is_err());

    // Reject recursive chown on shared system roots
    assert!(validate_chown_target_path("/usr/local/bin").is_err());
    assert!(validate_chown_target_path("/etc/default").is_err());
    assert!(validate_chown_target_path("/etc").is_err());
    assert!(validate_chown_target_path("/var/lib").is_err());
    assert!(validate_chown_target_path("/var/lib/fail2ban").is_ok());

    // Reject shell injection in APT package names
    let bad_step = DeclarativeStep::AptInstall {
        packages: vec!["fail2ban; rm -rf /".to_string()],
        progress_pct: 20,
        description: "bad".to_string(),
    };
    assert!(validate_step(&bad_step).is_err());

    // Reject root user purge
    let bad_user = DeclarativeStep::PurgeSystemUser {
        username: "root".to_string(),
        home_dir: None,
        progress_pct: 50,
        description: "bad".to_string(),
    };
    assert!(validate_step(&bad_user).is_err());
}

#[tokio::test]
async fn test_failure_triggers_rollback_and_preserves_prior_config_and_lock_absence() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("rollback-recovery");
    let env_cfg = PackageExecutionEnv::isolated(&root);

    // Pre-populate an existing /etc/fail2ban/jail.local to verify .bak-af rollback restoration
    let jail_path = root.join("etc/fail2ban/jail.local");
    fs::create_dir_all(jail_path.parent().unwrap()).unwrap();
    fs::write(&jail_path, "# previous user custom config\nmaxretry = 9\n").unwrap();

    let mock = MockCommandRunner {
        fail_on_call: Some(6),
        ..Default::default()
    };
    let executor = DeclarativePackageExecutor::with_runner(env_cfg, mock);
    let recipe = get_declarative_recipe("fail2ban").unwrap();

    let mut phases = Vec::new();
    let err = executor
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |ev| phases.push(ev.phase),
        )
        .await
        .unwrap_err();

    assert!(err.to_string().contains("systemctl"));
    assert!(phases.contains(&ExecutionPhase::Rollback));
    assert!(phases.contains(&ExecutionPhase::Failed));

    // Lockfile must NOT have been written
    assert!(!root.join("install/.fail2ban.lock").exists());

    // Previous jail.local must be preserved and no .bak-af left behind
    let restored = fs::read_to_string(&jail_path).unwrap();
    assert_eq!(restored, "# previous user custom config\nmaxretry = 9\n");
    assert!(!root.join("etc/fail2ban/jail.local.bak-af").exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_targz_extraction_rejects_missing_or_non_elf_member() {
    let root = create_isolated_test_dir("targz-extract");
    let archive_path = root.join("sample.tar.gz");
    let dest_dir = root.join("usr/local/bin");
    fs::create_dir_all(&dest_dir).unwrap();

    // Build a valid .tar.gz containing an ELF binary `autobrr`
    {
        let file = File::create(&archive_path).unwrap();
        let enc = GzEncoder::new(file, Compression::default());
        let mut tar = tar::Builder::new(enc);
        let payload = create_mock_elf_payload(2048);
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "autobrr", payload.as_slice())
            .unwrap();
        tar.finish().unwrap();
    }

    let mut journal = RollbackJournal::new(Some(root.clone()));
    extract_binaries_from_targz(
        &archive_path,
        &dest_dir,
        &["autobrr".to_string()],
        0o755,
        true,
        &mut journal,
    )
    .expect("valid ELF member should extract cleanly");
    assert!(dest_dir.join("autobrr").is_file());

    // Requesting a non-existent binary member must fail
    let missing_err = extract_binaries_from_targz(
        &archive_path,
        &dest_dir,
        &["missing-bin".to_string()],
        0o755,
        true,
        &mut journal,
    )
    .unwrap_err();
    assert!(missing_err.to_string().contains("missing-bin"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_cross_process_lock_preserves_inode_and_does_not_truncate_on_conflict() {
    let root = create_isolated_test_dir("flock-inode");
    let env_cfg = PackageExecutionEnv::isolated(&root);

    let guard1 = CrossProcessLockGuard::try_acquire(&env_cfg, "fail2ban")
        .expect("initial lock acquisition must succeed");
    let flock_path = CrossProcessLockGuard::resolve_flock_path(&env_cfg).unwrap();
    assert!(flock_path.is_file());

    let initial_content = fs::read_to_string(&flock_path).unwrap();
    assert!(initial_content.contains("pkg=fail2ban"));

    #[cfg(unix)]
    let inode_before = {
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata(&flock_path).unwrap().ino();

        // Contending lock attempt must fail with LockConflict WITHOUT truncating the file
        let conflict_err = CrossProcessLockGuard::try_acquire(&env_cfg, "other-pkg");
        assert!(matches!(
            conflict_err,
            Err(PackageExecutorError::LockConflict(_))
        ));
        let content_during_conflict = fs::read_to_string(&flock_path).unwrap();
        assert_eq!(
            content_during_conflict, initial_content,
            "contending opener must not truncate persistent lock file before acquiring flock"
        );
        assert_eq!(fs::metadata(&flock_path).unwrap().ino(), ino);
        ino
    };

    drop(guard1);
    // Persistent flock file must NEVER be unlinked on Drop
    assert!(
        flock_path.is_file(),
        "persistent flock file must remain on disk after guard drop"
    );

    let guard2 = CrossProcessLockGuard::try_acquire(&env_cfg, "other-pkg")
        .expect("second lock acquisition after drop must succeed");
    let updated_content = fs::read_to_string(&flock_path).unwrap();
    assert!(updated_content.contains("pkg=other-pkg"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode_after = fs::metadata(&flock_path).unwrap().ino();
        assert_eq!(
            inode_before, inode_after,
            "persistent flock file must retain the exact same inode across lock cycles"
        );
    }
    drop(guard2);

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn test_queued_lock_wait_honors_cancellation_and_rejects_duplicate_inflight() {
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("queued-cancel");
    let env_cfg = PackageExecutionEnv::isolated(&root);

    // Hold the process-wide package mutex to force the next operation to queue
    let held_mutex = crate::PACKAGE_MUTEX.lock().await;

    let mock = MockCommandRunner::default();
    let executor = Arc::new(DeclarativePackageExecutor::with_runner(env_cfg, mock));
    let recipe = get_declarative_recipe("fail2ban").unwrap();
    let cancel = CancellationToken::new();

    let exec_clone = Arc::clone(&executor);
    let recipe_clone = recipe.clone();
    let cancel_clone = cancel.clone();
    let queued_task = tokio::spawn(async move {
        exec_clone
            .execute_recipe(&recipe_clone, PackageAction::Install, cancel_clone, |_| {})
            .await
    });

    // Wait briefly until the queued task registers its in-flight cancellation token
    for _ in 0..50 {
        if is_package_execution_active("fail2ban") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        is_package_execution_active("fail2ban"),
        "queued task must register cancellation before waiting on PACKAGE_MUTEX"
    );

    // Duplicate in-flight operation for the same package ID must be rejected immediately
    let dup_res = executor
        .execute_recipe(
            &recipe,
            PackageAction::Install,
            CancellationToken::new(),
            |_| {},
        )
        .await;
    assert!(matches!(
        dup_res,
        Err(PackageExecutorError::LockConflict(_))
    ));

    // Cancel the queued operation while `held_mutex` is still held
    assert!(cancel_package_execution("fail2ban"));

    let queued_res = tokio::time::timeout(Duration::from_secs(2), queued_task)
        .await
        .expect("queued task must abort promptly on cancellation without waiting for mutex")
        .unwrap();
    assert!(matches!(
        queued_res,
        Err(PackageExecutorError::Cancelled(_))
    ));
    assert!(!is_package_execution_active("fail2ban"));

    drop(held_mutex);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_ancestor_symlink_escape_and_unexpected_lstat_errors_propagated() {
    let root = create_isolated_test_dir("ancestor-lstat");
    let outside = create_isolated_test_dir("ancestor-outside");

    // 1. Verify non-NotFound lstat errors (e.g. PermissionDenied / EACCES) are propagated
    // rather than swallowed as NotFound.
    let target = root.join("etc/fail2ban/jail.local");
    let perm_err = validate_path_ancestors_with_lstat(&target, Some(&root), |p| {
        if p.ends_with("fail2ban") {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated EACCES on ancestor",
            ))
        } else {
            fs::symlink_metadata(p).map(|metadata| metadata.file_type().is_symlink())
        }
    });
    assert!(matches!(perm_err, Err(PackageExecutorError::Io(_))));

    // 2. On Unix, verify symlinked ancestor directory and ENOTDIR ancestor are rejected
    #[cfg(unix)]
    {
        let etc_dir = root.join("etc");
        fs::create_dir_all(&etc_dir).unwrap();
        let symlink_dir = etc_dir.join("fail2ban");
        std::os::unix::fs::symlink(&outside, &symlink_dir).unwrap();

        let env_cfg = PackageExecutionEnv::isolated(&root);
        let sym_res = env_cfg.resolve_path("/etc/fail2ban/jail.local");
        assert!(
            matches!(sym_res, Err(PackageExecutorError::SecurityViolation(_))),
            "symlink ancestor must be rejected with SecurityViolation"
        );

        // Create regular file `etc/not_a_dir` and query `etc/not_a_dir/child/conf` -> ENOTDIR Io error
        let file_ancestor = etc_dir.join("not_a_dir");
        fs::write(&file_ancestor, b"not a directory").unwrap();
        let enotdir_path = file_ancestor.join("child").join("conf");
        let enotdir_res = validate_filesystem_path(&enotdir_path, Some(&root));
        assert!(
            matches!(enotdir_res, Err(PackageExecutorError::Io(_))),
            "ENOTDIR on ancestor traversal must propagate as PackageExecutorError::Io"
        );
    }

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn script_exit_error_carries_the_scripts_own_reason() {
    let marker = |lines: &[&str]| {
        let mut reason = None;
        for line in lines {
            record_script_error(line, &mut reason);
        }
        format_script_exit_error(1, reason.as_deref())
    };

    assert_eq!(
        marker(&["[INFO] Preparing"]),
        "__RUNNER_EXIT_ERROR__:exit status 1\n"
    );
    // The closing line of the script's ERR trap does not hide the reason printed before it.
    assert_eq!(
        marker(&[
            "[ERROR] Tailscale is not connected (state: NeedsLogin).",
            "[ERROR] TailRemote installation failed; see /var/log/tailremote.log.",
        ]),
        "__RUNNER_EXIT_ERROR__:exit status 1: Tailscale is not connected (state: NeedsLogin).\n"
    );
    // Without another reason it is still better than a bare exit code, and a later error replaces it.
    assert_eq!(
        marker(&["[ERROR] Removal failed; see /var/log/app.log."]),
        "__RUNNER_EXIT_ERROR__:exit status 1: Removal failed; see /var/log/app.log.\n"
    );
    // The script's exit code stays the first one in the text, where readers look for it.
    assert_eq!(
        marker(&["[ERROR] first", "[ERROR] curl failed with exit code 22"]),
        "__RUNNER_EXIT_ERROR__:exit status 1: curl failed with exit code 22\n"
    );
}
