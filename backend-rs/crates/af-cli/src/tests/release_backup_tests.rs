use super::{create_sample_sqlite_db, MockRunnerTransport, TempTestDir, ENV_TEST_LOCK};
use crate::*;
use af_models::SelfUpdateJobStatus;
use std::fs;
use std::path::Path;

#[test]
fn backup_commands_create_verify_list_and_run_non_destructive_restore_preflight_via_af_host() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempTestDir::new("backup-e2e");
    let host_root = tmp.path().join("host");
    let live_db = host_root.join("var/lib/aetherflow/aetherflow.sqlite");
    create_sample_sqlite_db(&live_db);

    let etc_af = host_root.join("etc/AetherFlow");
    fs::create_dir_all(&etc_af).unwrap();
    fs::write(etc_af.join("settings.conf"), b"theme=dark\n").unwrap();

    let root_str = host_root.to_string_lossy().to_string();
    let transport = MockRunnerTransport::default();

    // 1. Create a full host archive backup with chunk splitting in isolated root
    let create_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "create",
        "--archive",
        "--timestamp",
        "2026-10-31-180000",
        "--chunk-size",
        "512",
    ])
    .unwrap();
    let create_env = execute_invocation(&create_inv, &transport);
    assert_eq!(
        create_env.status, "ok",
        "backup create failed: {}",
        create_env.message
    );

    let archive_name = "aetherflow-backup-2026-10-31-180000.tar.gz";

    // 2. List backups
    let list_inv = parse_cli_args(["--json", "--root", &root_str, "backup", "list"]).unwrap();
    let list_env = execute_invocation(&list_inv, &transport);
    assert_eq!(list_env.status, "ok");
    let list_data = list_env.data.unwrap();
    assert_eq!(list_data["count"], 1);
    assert_eq!(list_data["items"][0]["filename"], archive_name);
    assert_eq!(list_data["items"][0]["checksum_present"], true);
    assert_eq!(list_data["items"][0]["manifest_present"], true);

    // 3. Verify backup artifact and sidecar/manifest
    let verify_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "verify",
        archive_name,
    ])
    .unwrap();
    let verify_env = execute_invocation(&verify_inv, &transport);
    assert_eq!(verify_env.status, "ok");

    // 4. Run NON-DESTRUCTIVE restore-preflight into an isolated staging directory
    let stage_target = tmp.path().join("restore-preflight-stage");
    let stage_str = stage_target.to_string_lossy().to_string();
    let preflight_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "restore-preflight",
        archive_name,
        "--target-root",
        &stage_str,
    ])
    .unwrap();
    let preflight_env = execute_invocation(&preflight_inv, &transport);
    assert_eq!(
        preflight_env.status, "ok",
        "restore-preflight failed: {}",
        preflight_env.message
    );
    let plan_data = preflight_env.data.unwrap();
    assert_eq!(plan_data["non_destructive_only"], true);
    assert!(
        !stage_target.exists(),
        "restore-preflight must never write to target_root"
    );

    // 5. Verify destructive `af backup restore` without confirmation fails closed with UnsupportedOperation (exit code 6)
    let restore_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "restore",
        archive_name,
    ])
    .unwrap();
    let restore_env = execute_invocation(&restore_inv, &transport);
    assert_eq!(restore_env.status, "error");
    assert_eq!(
        restore_env.exit_code,
        CliExitCode::UnsupportedOperation.as_i32()
    );
    assert!(restore_env.message.contains("explicitly unsupported"));

    // 6. Verify confirmed `af backup restore --confirm-destructive-restore` succeeds into isolated staging target
    let confirmed_restore_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "restore",
        archive_name,
        "--target-root",
        &stage_str,
        "--confirm-destructive-restore",
        "--allow-overwrite",
    ])
    .unwrap();
    let confirmed_env = execute_invocation(&confirmed_restore_inv, &transport);
    assert_eq!(
        confirmed_env.status, "ok",
        "confirmed restore failed: {}",
        confirmed_env.message
    );
    assert!(stage_target
        .join("var/lib/aetherflow/aetherflow.sqlite")
        .is_file());
    assert!(stage_target.join("etc/AetherFlow/settings.conf").is_file());
}

#[test]
fn release_local_deploy_and_rollback_write_status_receipts_and_honor_root_conf() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempTestDir::new("release-status-receipt");
    let root_str = tmp.path().to_string_lossy().to_string();
    let transport = MockRunnerTransport::default();

    let rel_v1 = tmp.path().join("opt/AetherFlow/releases/v4.0.0");
    let rel_v2 = tmp.path().join("opt/AetherFlow/releases/v4.0.1");
    fs::create_dir_all(&rel_v1).unwrap();
    fs::create_dir_all(&rel_v2).unwrap();
    let etc_dir = tmp.path().join("etc/aetherflow");
    fs::create_dir_all(&etc_dir).unwrap();
    fs::write(
        etc_dir.join("release-manager.conf"),
        "RELEASE_CHANNEL=\"nightly\"\nMAX_RELEASES=4\n",
    )
    .unwrap();

    // 1. `af --root <root> release status` loads `<root>/etc/aetherflow/release-manager.conf`
    let status_inv = parse_cli_args(["--json", "--root", &root_str, "release", "status"]).unwrap();
    let status_env = execute_invocation(&status_inv, &transport);
    assert_eq!(status_env.status, "ok", "{}", status_env.message);
    let data = status_env.data.unwrap();
    assert_eq!(data["configured_channel"], "nightly");

    // 2. Local rollback fails when no `previous` slot exists and writes a `failed` receipt
    let fail_receipt_path = tmp
        .path()
        .join("var/lib/aetherflow/.self-update-jobs/job-fail.json");
    let fail_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "release",
        "rollback",
        "--local",
        "--job-status-file",
        fail_receipt_path.to_str().unwrap(),
        "--job-unit",
        "aetherflow-self-update-rollback-nightly-12345678.service",
    ])
    .unwrap();
    let fail_env = execute_invocation(&fail_inv, &transport);
    assert_eq!(fail_env.status, "error");
    let fail_receipt: SelfUpdateJobStatus =
        serde_json::from_str(&fs::read_to_string(&fail_receipt_path).unwrap()).unwrap();
    assert_eq!(fail_receipt.status, "failed");
    assert!(fail_receipt.completed);
    assert!(!fail_receipt.success);
    assert_ne!(fail_receipt.exit_code, Some(0));
    assert!(!fail_receipt.error.is_empty());
    let retry_closed_receipt = execute_invocation(&fail_inv, &transport);
    assert_eq!(retry_closed_receipt.status, "error");
    assert!(retry_closed_receipt
        .message
        .contains("admission was closed"));

    // 3. Dry-run local rollback with `.previous_release` in dry_run_root succeeds and writes a `succeeded` receipt
    #[cfg(unix)]
    {
        let dry_releases = tmp.path().join("tmp/aetherflow-dryrun/releases");
        fs::create_dir_all(&dry_releases).unwrap();
        fs::write(
            dry_releases.join(".previous_release"),
            format!("{}\n", rel_v1.display()),
        )
        .unwrap();
        let ok_receipt_path = tmp
            .path()
            .join("var/lib/aetherflow/.self-update-jobs/job-ok.json");
        let ok_inv = parse_cli_args([
            "--json",
            "--dry-run",
            "--root",
            &root_str,
            "release",
            "rollback",
            "--local",
            "--job-status-file",
            ok_receipt_path.to_str().unwrap(),
            "--job-unit",
            "aetherflow-self-update-rollback-nightly-87654321.service",
        ])
        .unwrap();
        let ok_env = execute_invocation(&ok_inv, &transport);
        assert_eq!(ok_env.status, "ok", "{}", ok_env.message);
        let ok_receipt: SelfUpdateJobStatus =
            serde_json::from_str(&fs::read_to_string(&ok_receipt_path).unwrap()).unwrap();
        assert_eq!(ok_receipt.status, "succeeded");
        assert!(ok_receipt.completed);
        assert!(ok_receipt.success);
        assert_eq!(ok_receipt.exit_code, Some(0));
    }
}

#[test]
fn runner_dispatched_release_and_update_commands_reject_local_root_and_config_overrides() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = TempTestDir::new("runner-release-override-reject");
    let root_str = sandbox.path().to_string_lossy().to_string();
    let conf_path = sandbox.path().join("custom.conf");
    fs::write(&conf_path, "RELEASE_CHANNEL=\"nightly\"\n").unwrap();
    let conf_str = conf_path.to_string_lossy().to_string();
    let status_file = sandbox.path().join("job.json");
    let status_str = status_file.to_string_lossy().to_string();

    let rejected_arg_sets: Vec<Vec<&str>> = vec![
        vec!["--json", "--root", &root_str, "release", "deploy"],
        vec!["--json", "--root", &root_str, "release", "rollback"],
        vec!["--json", "release", "deploy", "--config", &conf_str],
        vec!["--json", "release", "deploy", "--keep-releases", "3"],
        vec![
            "--json",
            "release",
            "deploy",
            "--job-status-file",
            &status_str,
        ],
        vec![
            "--json",
            "release",
            "deploy",
            "--job-unit",
            "aetherflow-self-update-deploy-stable-12345678.service",
        ],
        vec!["--json", "--root", &root_str, "update"],
        vec!["--json", "--root", &root_str, "upgrade"],
    ];

    for raw_args in rejected_arg_sets {
        let transport = MockRunnerTransport::default();
        let invocation = parse_cli_args(raw_args.clone()).unwrap();
        let envelope = execute_invocation(&invocation, &transport);
        assert_eq!(
            envelope.status, "error",
            "expected error for {:?}",
            raw_args
        );
        assert_eq!(
            envelope.exit_code,
            CliExitCode::UsageOrValidation.as_i32(),
            "expected validation exit code for {:?}: {}",
            raw_args,
            envelope.message
        );
        assert!(
            transport.self_update_calls.lock().unwrap().is_empty(),
            "runner socket must not be invoked when local overrides are rejected: {:?}",
            raw_args
        );
    }
}

#[test]
fn isolated_root_backup_cli_rejects_out_of_root_backup_dir_and_contains_staging_sqlite_override() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = TempTestDir::new("backup-cli-containment");
    let root_dir = sandbox.path().join("iso-root");
    let outside_dir = sandbox.path().join("outside-backups");
    fs::create_dir_all(&root_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    let bad_inv = parse_cli_args([
        "--json",
        "--root",
        root_dir.to_str().unwrap(),
        "backup",
        "create",
        "--backup-dir",
        outside_dir.to_str().unwrap(),
    ])
    .unwrap();
    let bad_env = execute_invocation(&bad_inv, &MockRunnerTransport::default());
    assert_eq!(bad_env.status, "error");
    assert_eq!(bad_env.exit_code, CliExitCode::UsageOrValidation.as_i32());
    assert!(bad_env.message.contains("outside active isolated root"));

    let db_path = root_dir.join("srv/custom-af/aetherflow.sqlite");
    let backup_dir = root_dir.join("var/lib/aetherflow/backups");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    fs::create_dir_all(&backup_dir).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA user_version = 7;
         CREATE TABLE sample (id INTEGER PRIMARY KEY, label TEXT NOT NULL);
         INSERT INTO sample (id, label) VALUES (1, 'contained');",
    )
    .unwrap();
    drop(conn);

    let mut backup_cfg = af_host::HostBackupConfig::for_isolated_root(&root_dir, "v4.0.0");
    backup_cfg.backup_dir = backup_dir.clone();
    backup_cfg.sqlite_db_path = Some(db_path.clone());
    let receipt =
        af_host::create_sqlite_snapshot_backup(&backup_cfg, Some("20261103_110000")).unwrap();
    let backup_filename = receipt
        .primary_artifact_path
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let stage_target = root_dir.join("var/lib/aetherflow/restore-staging/stage-one");
    let preflight_inv = parse_cli_args([
        "--json",
        "--root",
        root_dir.to_str().unwrap(),
        "backup",
        "restore-preflight",
        &backup_filename,
        "--backup-dir",
        backup_dir.to_str().unwrap(),
        "--target-root",
        stage_target.to_str().unwrap(),
    ])
    .unwrap();
    let preflight_env = execute_invocation(&preflight_inv, &MockRunnerTransport::default());
    assert_eq!(preflight_env.status, "ok", "{}", preflight_env.message);
    let plan_items = preflight_env.data.unwrap()["items"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(plan_items.len(), 1);
    let destination_str = plan_items[0]["destination_path"].as_str().unwrap();
    assert!(
        Path::new(destination_str).starts_with(&stage_target),
        "staging restore destination '{}' escaped staging target '{}'",
        destination_str,
        stage_target.display()
    );

    let recover_inv = parse_cli_args([
        "--json",
        "--root",
        root_dir.to_str().unwrap(),
        "backup",
        "recover",
        "--backup-dir",
        backup_dir.to_str().unwrap(),
    ])
    .unwrap();
    let recover_env = execute_invocation(&recover_inv, &MockRunnerTransport::default());
    assert_eq!(recover_env.status, "ok", "{}", recover_env.message);
}

#[test]
fn backup_restore_dry_run_validates_traversal_and_missing_artifact_or_manifest() {
    let _env_guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sandbox = TempTestDir::new("backup-restore-dry-run");
    let root_dir = sandbox.path().join("host");
    let db_path = root_dir.join("var/lib/aetherflow/aetherflow.sqlite");
    create_sample_sqlite_db(&db_path);
    let root_str = root_dir.to_string_lossy().to_string();
    let transport = MockRunnerTransport::default();

    // Create a valid backup artifact + manifest inside isolated root
    let create_inv = parse_cli_args([
        "--json",
        "--root",
        &root_str,
        "backup",
        "create",
        "--sqlite-only",
        "--timestamp",
        "2026-11-22-080200",
    ])
    .unwrap();
    let create_env = execute_invocation(&create_inv, &transport);
    assert_eq!(create_env.status, "ok", "{}", create_env.message);
    let valid_filename = Path::new(
        create_env.data.as_ref().unwrap()["primary_artifact_path"]
            .as_str()
            .unwrap(),
    )
    .file_name()
    .unwrap()
    .to_str()
    .unwrap()
    .to_string();

    // 1. Valid backup artifact + manifest succeeds under --dry-run WITHOUT --confirm-destructive-restore.
    let dry_ok_inv = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "backup",
        "restore",
        &valid_filename,
    ])
    .unwrap();
    let dry_ok_env = execute_invocation(&dry_ok_inv, &transport);
    assert_eq!(dry_ok_env.status, "ok", "{}", dry_ok_env.message);

    // 2. Path traversal fails dry-run cleanly (both via CLI parser and direct command execution).
    assert!(parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "backup",
        "restore",
        "../../etc/passwd",
    ])
    .is_err());
    let direct_traversal_inv = ParsedInvocation {
        global: GlobalOptions {
            json: true,
            dry_run: true,
            root: Some(root_dir.clone()),
            ..GlobalOptions::default()
        },
        command: AfCommand::Backup(BackupCliCommand::RestoreDestructive {
            filename: "../../etc/passwd".to_string(),
            backup_dir: None,
            target_root: None,
            confirm_destructive_restore: false,
            allow_overwrite: false,
            operator_privileged: false,
            trusted_sqlite_uid: None,
            trusted_sqlite_gid: None,
        }),
    };
    let traversal_env = execute_invocation(&direct_traversal_inv, &transport);
    assert_eq!(traversal_env.status, "error");
    assert_eq!(
        traversal_env.exit_code,
        CliExitCode::UsageOrValidation.as_i32()
    );

    // 3. Missing artifact fails dry-run cleanly.
    let missing_inv = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "backup",
        "restore",
        "does-not-exist.sqlite",
    ])
    .unwrap();
    let missing_env = execute_invocation(&missing_inv, &transport);
    assert_eq!(missing_env.status, "error");
    assert_eq!(
        missing_env.exit_code,
        CliExitCode::PreflightOrIntegrityFailure.as_i32()
    );
    assert!(missing_env.message.contains("missing backup artifact"));

    // 4. Artifact present without required `.manifest.json` fails dry-run cleanly.
    let backup_dir = root_dir.join("var/lib/aetherflow/backups");
    fs::write(backup_dir.join("orphan.sqlite"), b"not-a-manifested-backup").unwrap();
    let missing_manifest_inv = parse_cli_args([
        "--json",
        "--dry-run",
        "--root",
        &root_str,
        "backup",
        "restore",
        "orphan.sqlite",
    ])
    .unwrap();
    let missing_manifest_env = execute_invocation(&missing_manifest_inv, &transport);
    assert_eq!(missing_manifest_env.status, "error");
    assert_eq!(
        missing_manifest_env.exit_code,
        CliExitCode::PreflightOrIntegrityFailure.as_i32()
    );
    assert!(missing_manifest_env
        .message
        .contains("missing required backup manifest"));
}
