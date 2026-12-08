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

#[test]
fn test_artifact_verification_size_magic_and_sha256() {
    let root = create_isolated_test_dir("artifact-verify");
    let small_file = root.join("small.bin");
    fs::write(&small_file, b"404: Not Found").unwrap();

    let default_policy = ArtifactVerificationPolicy::default();
    let err = verify_artifact_file(&small_file, &default_policy).unwrap_err();
    assert!(err.to_string().contains("too small"));

    // Valid ELF payload with matching SHA-256
    let elf_path = root.join("threadfin.bin");
    let elf_bytes = create_mock_elf_payload(4096);
    let expected_hash = hex::encode(Sha256::digest(&elf_bytes));
    fs::write(&elf_path, &elf_bytes).unwrap();

    let strict_policy = ArtifactVerificationPolicy {
        min_size_bytes: 1024,
        max_size_bytes: 1024 * 1024,
        expected_sha256: Some(expected_hash.clone()),
        arch_sha256: None,
        require_gzip_magic: false,
        require_elf_magic: true,
    };
    let actual_hash = verify_artifact_file(&elf_path, &strict_policy).unwrap();
    assert_eq!(actual_hash, expected_hash);

    // Wrong SHA-256 must fail
    let wrong_sha_policy = ArtifactVerificationPolicy {
        expected_sha256: Some(
            "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
        ),
        ..strict_policy
    };
    assert!(verify_artifact_file(&elf_path, &wrong_sha_policy).is_err());

    let _ = fs::remove_dir_all(&root);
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

#[cfg(unix)]
#[tokio::test]
async fn test_tokio_command_runner_process_group_cancellation_and_bounded_output() {
    let runner = TokioCommandRunner {
        respect_dry_run_env: false,
    };

    // 1. Process-group cancellation: child spawns a background grandchild that inherits
    // stdout/stderr and sleeps for 60s. Cancelling must kill the entire process group
    // and return promptly without hanging on the grandchild's open pipe.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel_trigger.cancel();
    });

    let args = vec!["-c".to_string(), "sh -c 'sleep 60' & sleep 60".to_string()];
    let res = tokio::time::timeout(
        Duration::from_secs(3),
        runner.run_command("sh", &args, &[], &cancel),
    )
    .await
    .expect("process-group cancellation must not hang waiting on background descendant pipes");
    assert!(matches!(res, Err(PackageExecutorError::Cancelled(_))));

    // 2. Bounded output retention: command emitting > MAX_COMMAND_OUTPUT_BYTES must be
    // drained cleanly without OOM or pipe deadlock, and truncated with marker.
    let noisy_args = vec![
        "-c".to_string(),
        "head -c 150000 /dev/zero | tr '\\0' 'A'".to_string(),
    ];
    let out = runner
        .run_command("sh", &noisy_args, &[], &CancellationToken::new())
        .await
        .expect("noisy command should succeed with bounded output");
    assert!(out.success());
    assert!(out.stdout.len() <= MAX_COMMAND_OUTPUT_BYTES + 64);
    assert!(out.stdout.contains("[output truncated]"));

    // 3. AFM-004: Supervised rollback grace window allows Bash TERM/EXIT traps to spawn
    // cp/mv and restore backups (~100ms) cleanly before SIGKILL is ever sent.
    let trap_dir = create_isolated_test_dir("afm-004-trap-grace");
    let live_state = trap_dir.join("live.state");
    let backup_state = trap_dir.join("backup.state");
    let marker_file = trap_dir.join("rollback.marker");
    fs::write(&live_state, "schema-v1-stable\n").unwrap();
    fs::write(&backup_state, "schema-v1-stable\n").unwrap();

    let script = format!(
        r#"
set -e
rollback_done=0
rollback() {{
    if [ "$rollback_done" -eq 1 ]; then return; fi
    rollback_done=1
    echo "rollback_started=true" > "{marker}"
    sleep 0.08
    cp "{backup}" "{live}.tmp"
    mv "{live}.tmp" "{live}"
    echo "rollback_completed=true" >> "{marker}"
}}
trap rollback TERM EXIT
echo "schema-v2-migrated" > "{live}"
sleep 30
"#,
        marker = marker_file.display(),
        backup = backup_state.display(),
        live = live_state.display()
    );

    let trap_cancel = CancellationToken::new();
    let trap_cancel_trigger = trap_cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        trap_cancel_trigger.cancel();
    });

    let trap_args = vec!["-c".to_string(), script];
    let trap_res = runner
        .run_command("bash", &trap_args, &[], &trap_cancel)
        .await;
    assert!(matches!(trap_res, Err(PackageExecutorError::Cancelled(_))));
    let marker_contents = fs::read_to_string(&marker_file).unwrap_or_default();
    assert!(
            marker_contents.contains("rollback_started=true")
                && marker_contents.contains("rollback_completed=true"),
            "expected TERM/EXIT trap to complete rollback within grace window, got: {marker_contents:?}"
        );
    assert_eq!(
        fs::read_to_string(&live_state).unwrap(),
        "schema-v1-stable\n"
    );
    let _ = fs::remove_dir_all(&trap_dir);
}
