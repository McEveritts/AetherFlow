use super::*;

#[test]
fn test_secret_redaction_comprehensive() {
    let input = r#"{"access_token": "secret_tok_123", "refresh_token": "ref_456", "private_key": "priv_key_789"}"#;
    let redacted = redact_secrets(input);
    assert!(!redacted.contains("secret_tok_123"));
    assert!(!redacted.contains("ref_456"));
    assert!(!redacted.contains("priv_key_789"));
    assert!(redacted.contains("[REDACTED]"));

    let kv_input = "access_token: tok_abc; refresh-token = ref_xyz; 'private_key': 'key_123'; auth_token=auth999; session_token: sess111";
    let kv_redacted = redact_secrets(kv_input);
    assert!(!kv_redacted.contains("tok_abc"));
    assert!(!kv_redacted.contains("ref_xyz"));
    assert!(!kv_redacted.contains("key_123"));
    assert!(!kv_redacted.contains("auth999"));
    assert!(!kv_redacted.contains("sess111"));
    assert!(kv_redacted.contains("[REDACTED]"));

    // Escaped quotes and backslashes inside JSON
    let escaped_input = r#"{"password": "my\"super\\secret"}"#;
    let escaped_redacted = redact_secrets(escaped_input);
    assert!(!escaped_redacted.contains("super"));
    assert!(!escaped_redacted.contains("secret"));
    assert!(escaped_redacted.contains("[REDACTED]"));

    // Nested JSON objects and multiline JSON secrets
    let nested_multiline = "{\n  \"service\": \"auth\",\n  \"config\": {\n    \"api_key\": \"nested_key_xyz\",\n    \"user_password\": \"multi\\nline\\\"secret\"\n  }\n}";
    let nested_redacted = redact_secrets(nested_multiline);
    assert!(!nested_redacted.contains("nested_key_xyz"));
    assert!(!nested_redacted.contains("multi\\nline"));
    assert!(nested_redacted.contains("[REDACTED]"));

    // Truncated JSON string at end of line
    let truncated_json = r#"error payload: {"password": "partial_secret_without_end"#;
    let trunc_redacted = redact_secrets(truncated_json);
    assert!(!trunc_redacted.contains("partial_secret"));
    assert!(trunc_redacted.contains("[REDACTED]"));

    // Key-value pairs with escaped quotes
    let kv_escaped = r#"password="my\"escaped\\pass" token='another\'tok'"#;
    let kv_esc_redacted = redact_secrets(kv_escaped);
    assert!(!kv_esc_redacted.contains("escaped"));
    assert!(!kv_esc_redacted.contains("another"));
    assert!(kv_esc_redacted.contains("[REDACTED]"));
}

#[test]
fn test_strict_redaction_without_embedded_marker_bypass() {
    // Direct is_already_redacted unit tests
    assert!(!is_already_redacted("admin:prefix[REDACTED]suffix"));
    assert!(!is_already_redacted("Bearer prefix[REDACTED]suffix"));
    assert!(!is_already_redacted(
        "\"password\": \"prefix[REDACTED]suffix\""
    ));
    assert!(!is_already_redacted("prefix[REDACTED]suffix"));
    assert!(!is_already_redacted(
        "https://admin:prefix[REDACTED]suffix@example.com/api"
    ));
    assert!(!is_already_redacted("[REDACTED]something"));
    assert!(!is_already_redacted("something[REDACTED]"));

    assert!(is_already_redacted("[REDACTED]"));
    assert!(is_already_redacted("\"[REDACTED]\""));
    assert!(is_already_redacted("'[REDACTED]'"));
    assert!(is_already_redacted("\"\"[REDACTED]\"\""));
    assert!(is_already_redacted("[REDACTED_URL]"));
    assert!(is_already_redacted("Basic [REDACTED]"));
    assert!(is_already_redacted("Bearer [REDACTED]"));
    assert!(is_already_redacted("Token [REDACTED]"));
    assert!(is_already_redacted("Digest [REDACTED]"));
    assert!(is_already_redacted("Bearer \"[REDACTED]\""));

    // 1. admin:prefix[REDACTED]suffix in curl credentials
    let curl_in = "curl -u admin:prefix[REDACTED]suffix https://example.com/api";
    let curl_red = redact_secrets(curl_in);
    assert!(!curl_red.contains("prefix"));
    assert!(!curl_red.contains("suffix"));
    assert!(!curl_red.contains("admin:prefix"));
    assert_eq!(curl_red, "curl -u [REDACTED] https://example.com/api");
    assert_eq!(
        redact_secrets(&curl_red),
        curl_red,
        "curl redaction must be idempotent"
    );

    // 2. Bearer prefix[REDACTED]suffix in auth header
    let bearer_in = "Authorization: Bearer prefix[REDACTED]suffix";
    let bearer_red = redact_secrets(bearer_in);
    assert!(!bearer_red.contains("prefix"));
    assert!(!bearer_red.contains("suffix"));
    assert_eq!(bearer_red, "Authorization: Bearer [REDACTED]");
    assert_eq!(
        redact_secrets(&bearer_red),
        bearer_red,
        "Bearer redaction must be idempotent"
    );

    let standalone_bearer = "Bearer prefix[REDACTED]suffix";
    let sb_red = redact_secrets(standalone_bearer);
    assert!(!sb_red.contains("prefix"));
    assert!(!sb_red.contains("suffix"));
    assert_eq!(sb_red, "Bearer [REDACTED]");
    assert_eq!(
        redact_secrets(&sb_red),
        sb_red,
        "Standalone Bearer redaction must be idempotent"
    );

    // 3. "password": "prefix[REDACTED]suffix" in JSON and KV
    let json_in = r#"{"password": "prefix[REDACTED]suffix"}"#;
    let json_red = redact_secrets(json_in);
    assert!(!json_red.contains("prefix"));
    assert!(!json_red.contains("suffix"));
    assert_eq!(json_red, r#"{"password":"[REDACTED]"}"#);
    assert_eq!(
        redact_secrets(&json_red),
        json_red,
        "JSON password redaction must be idempotent"
    );

    let raw_kv_in = r#""password": "prefix[REDACTED]suffix""#;
    let raw_kv_red = redact_secrets(raw_kv_in);
    assert!(!raw_kv_red.contains("prefix"));
    assert!(!raw_kv_red.contains("suffix"));
    assert_eq!(raw_kv_red, r#""password": "[REDACTED]""#);
    assert_eq!(
        redact_secrets(&raw_kv_red),
        raw_kv_red,
        "Raw KV password redaction must be idempotent"
    );

    // 4. https://admin:prefix[REDACTED]suffix@example.com/api in URL credentials
    let url_in = "https://admin:prefix[REDACTED]suffix@example.com/api";
    let url_red = redact_secrets(url_in);
    assert!(!url_red.contains("prefix"));
    assert!(!url_red.contains("suffix"));
    assert_eq!(url_red, "https://[REDACTED]@example.com/api");
    assert_eq!(
        redact_secrets(&url_red),
        url_red,
        "URL credential redaction must be idempotent"
    );
}

#[test]
fn test_parse_diagnostic_markers_redacts_before_stage_extraction() {
    // Team 8 F-12: credentials embedded after `stage:` / `stage=` must never leak into `failed_stage`
    for (input, forbidden) in [
        ("https://stage:SUPER_SECRET@example.com", "SUPER_SECRET"),
        ("Cookie: stage=SUPER_SECRET", "SUPER_SECRET"),
        ("Set-Cookie: stage=SUPER_SECRET; HttpOnly", "SUPER_SECRET"),
        ("Authorization: Bearer stage=SUPER_SECRET", "SUPER_SECRET"),
        (
            "curl -u stage:SUPER_SECRET https://example.com",
            "SUPER_SECRET",
        ),
        (
            concat!("pass", "word=\"stage=SUPER_SECRET\""),
            "SUPER_SECRET",
        ),
        (
            r#"{"password": "stage=SUPER_SECRET", "token": "exit code 42"}"#,
            "SUPER_SECRET",
        ),
    ] {
        let (stage, exit_code, summary) = parse_diagnostic_markers(input);
        assert!(
            stage.as_deref().is_none_or(|s| !s.contains(forbidden)),
            "failed_stage leaked {forbidden:?} for {input:?}: {stage:?}"
        );
        assert_eq!(
            stage, None,
            "redacted secret should not yield a fake stage for {input:?}: {stage:?}"
        );
        if input.contains(r#""token": "exit code 42""#) {
            assert_eq!(exit_code, None);
        }
        let summary_text = summary.expect("non-empty input produces summary");
        assert!(
            !summary_text.contains(forbidden),
            "summary leaked {forbidden:?} for {input:?}: {summary_text:?}"
        );
        assert!(
            summary_text.contains("[REDACTED]"),
            "summary should contain [REDACTED] for {input:?}: {summary_text:?}"
        );
    }

    // Normal diagnostic marker extraction remains 100% intact
    let (stage, code, summary) =
        parse_diagnostic_markers("[STAGE:preflight_check] failed with exit code 2");
    assert_eq!(stage.as_deref(), Some("preflight_check"));
    assert_eq!(code, Some(2));
    assert_eq!(
        summary.as_deref(),
        Some("[STAGE:preflight_check] failed with exit code 2")
    );

    let (stage, code, summary) =
        parse_diagnostic_markers("stage=download error_code=E_NET exit status: 28");
    assert_eq!(stage.as_deref(), Some("download"));
    assert_eq!(code, Some(28));
    assert!(summary.unwrap().contains("error_code=E_NET"));

    let (stage, code, _) = parse_diagnostic_markers("stage: configure_app exited with code 1");
    assert_eq!(stage.as_deref(), Some("configure_app"));
    assert_eq!(code, Some(1));

    let (stage, code, _) =
        parse_diagnostic_markers("Failed in stage 'verify-target' failed with code 7");
    assert_eq!(stage.as_deref(), Some("verify-target"));
    assert_eq!(code, Some(7));

    // Legitimate stage + sibling credential still extracts stage while redacting summary
    let (stage, code, summary) =
        parse_diagnostic_markers("stage=install_pkg password=SUPER_SECRET exited with code 127");
    assert_eq!(stage.as_deref(), Some("install_pkg"));
    assert_eq!(code, Some(127));
    let summary_text = summary.unwrap();
    assert!(!summary_text.contains("SUPER_SECRET"));
    assert!(summary_text.contains("password=[REDACTED]"));

    assert_eq!(parse_diagnostic_markers(""), (None, None, None));
    assert_eq!(parse_diagnostic_markers("   \n\t  "), (None, None, None));
}

fn isolated_package_jobs_unit_test(name: &str) -> bool {
    if std::env::var("AF_PACKAGE_JOBS_UNIT_CHILD").as_deref() == Ok(name) {
        return false;
    }
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("AF_PACKAGE_JOBS_UNIT_CHILD", name)
        .status()
        .unwrap()
        .success());
    true
}

fn setup_package_jobs_unit_fixture() -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("af-pkgjobs-r13-{}", uuid::Uuid::new_v4()));
    std::env::set_var("AETHERFLOW_FS_ROOT", &root);
    std::env::set_var("AETHERFLOW_RELEASE_ROOT", &root);
    let cfg = af_release::ReleaseConfig::for_root(&root);
    let db_path = af_release::config::try_resolve_db_path(&cfg, None)
        .unwrap()
        .path;
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let packages = vec![af_models::Package {
        name: "fixture".into(),
        service_name: "fixture".into(),
        ..Default::default()
    }];
    let catalog = root.join("packages.json");
    std::fs::write(&catalog, serde_json::to_vec(&packages).unwrap()).unwrap();
    std::env::set_var("AETHERFLOW_PACKAGES_CONFIG", &catalog);
    (root, db_path)
}

#[test]
fn test_carbon_f09_in_memory_package_jobs_redact_versions_and_diagnostics() {
    let name =
        "package_jobs::unit_tests::test_carbon_f09_in_memory_package_jobs_redact_versions_and_diagnostics";
    if isolated_package_jobs_unit_test(name) {
        return;
    }
    let (root, _db_path) = setup_package_jobs_unit_fixture();

    // 1. try_start_package_job redacts expected_target_version and last_line on ingress
    assert!(try_start_package_job(PackageJobInfo {
        job_id: "job-mem-1".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 10,
        last_line: "Authorization: Bearer SUPER_SECRET_START_LINE".into(),
        started_at: "2026-11-27T00:00:00Z".into(),
        expected_target_version: Some(
            "https://admin:SUPER_SECRET_START_TARGET@example.com/pkg-1.0".into(),
        ),
    }));

    {
        let jobs = JOBS.lock().unwrap();
        let raw_active = &jobs.active["fixture"];
        assert!(!raw_active.last_line.contains("SUPER_SECRET_START_LINE"));
        assert!(raw_active.last_line.contains("[REDACTED]"));
        let raw_target = raw_active.expected_target_version.as_deref().unwrap();
        assert!(!raw_target.contains("SUPER_SECRET_START_TARGET"));
        assert_eq!(raw_target, "https://[REDACTED]@example.com/pkg-1.0");
    }

    let snap = package_job_snapshot().unwrap();
    assert_eq!(
        snap.active["fixture"].expected_target_version.as_deref(),
        Some("https://[REDACTED]@example.com/pkg-1.0")
    );
    assert_eq!(
        get_package_job_info("fixture")
            .unwrap()
            .expected_target_version
            .as_deref(),
        Some("https://[REDACTED]@example.com/pkg-1.0")
    );

    // 2. set_package_job_info redacts expected_target_version and last_line on ingress
    let updated = set_package_job_info(PackageJobInfo {
        job_id: "job-mem-1".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 45,
        last_line: "password=SUPER_SECRET_SET_LINE".into(),
        started_at: "2026-11-27T00:00:00Z".into(),
        expected_target_version: Some("1.1 --token=SUPER_SECRET_SET_TARGET".into()),
    })
    .expect("active job updated");
    assert!(!updated.last_line.contains("SUPER_SECRET_SET_LINE"));
    assert_eq!(
        updated.expected_target_version.as_deref(),
        Some("1.1 --token=[REDACTED]")
    );
    assert_eq!(
        get_package_job_info("fixture")
            .unwrap()
            .expected_target_version
            .as_deref(),
        Some("1.1 --token=[REDACTED]")
    );

    // 3. Defense-in-depth: package_job_snapshot() & get_package_job_info() sanitize even raw in-memory structs
    {
        let mut jobs = JOBS.lock().unwrap();
        let entry = jobs.active.get_mut("fixture").unwrap();
        entry.last_line = "Cookie: sid=SUPER_SECRET_INJECTED_LINE".into();
        entry.expected_target_version =
            Some("https://root:SUPER_SECRET_INJECTED_TARGET@example.com/v2".into());
    }
    let snap = package_job_snapshot().unwrap();
    assert!(!snap.active["fixture"]
        .last_line
        .contains("SUPER_SECRET_INJECTED_LINE"));
    assert_eq!(
        snap.active["fixture"].expected_target_version.as_deref(),
        Some("https://[REDACTED]@example.com/v2")
    );
    let info = get_package_job_info("fixture").unwrap();
    assert!(!info.last_line.contains("SUPER_SECRET_INJECTED_LINE"));
    assert_eq!(
        info.expected_target_version.as_deref(),
        Some("https://[REDACTED]@example.com/v2")
    );

    // 4. finish_package_job_with_diagnostics redacts expected_target_version, achieved_version, failed_stage, and summary
    let outcome = finish_package_job_with_diagnostics(
        "fixture",
        "update",
        false,
        Some(PackageJobFailure::TargetVerification),
        "job-mem-1",
        Some("verify password=SUPER_SECRET_STAGE".into()),
        Some(1),
        Some("Cookie: sid=SUPER_SECRET_SUMMARY".into()),
        Some("1.0 --token=SUPER_SECRET_FIN_TARGET".into()),
        Some("1.0 password=SUPER_SECRET_ACHIEVED".into()),
    )
    .expect("outcome returned");

    for (label, field) in [
        ("failed_stage", outcome.failed_stage.as_deref()),
        ("sanitized_summary", outcome.sanitized_summary.as_deref()),
        (
            "expected_target_version",
            outcome.expected_target_version.as_deref(),
        ),
        ("achieved_version", outcome.achieved_version.as_deref()),
    ] {
        let value = field.expect(label);
        assert!(
            !value.contains("SUPER_SECRET_"),
            "{label} leaked secret in returned outcome: {value:?}"
        );
        assert!(
            value.contains("[REDACTED]"),
            "{label} missing redaction marker: {value:?}"
        );
    }

    let snap_outcome = package_job_snapshot()
        .unwrap()
        .outcomes
        .remove("fixture")
        .expect("outcome present in snapshot");
    assert_eq!(snap_outcome, outcome);
    assert_eq!(get_package_job_outcome("fixture").unwrap(), outcome);

    // 5. Fallback to active job's expected_target_version when finish passes None is also sanitized
    assert!(try_start_package_job(PackageJobInfo {
        job_id: "job-mem-2".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 10,
        last_line: "ok".into(),
        started_at: "2026-11-27T00:01:00Z".into(),
        expected_target_version: Some("2.0 password=SUPER_SECRET_FALLBACK".into()),
    }));
    let outcome2 = finish_package_job_with_diagnostics(
        "fixture",
        "update",
        true,
        None,
        "job-mem-2",
        None,
        Some(0),
        None,
        None,
        Some("2.0 --secret=SUPER_SECRET_ACHIEVED2".into()),
    )
    .expect("outcome2 returned");
    assert_eq!(
        outcome2.expected_target_version.as_deref(),
        Some("2.0 password=[REDACTED]")
    );
    assert_eq!(
        outcome2.achieved_version.as_deref(),
        Some("2.0 --secret=[REDACTED]")
    );

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_carbon_f09_sqlite_package_jobs_redact_versions_and_never_overwrite_db_rows() {
    let name = "package_jobs::unit_tests::test_carbon_f09_sqlite_package_jobs_redact_versions_and_never_overwrite_db_rows";
    if isolated_package_jobs_unit_test(name) {
        return;
    }
    let (root, db_path) = setup_package_jobs_unit_fixture();
    initialize_package_jobs(Connection::open(&db_path).unwrap()).unwrap();

    // 1. Start job with SQLite store configured and secret-bearing expected_target_version / last_line
    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    assert!(try_start_package_job(PackageJobInfo {
        job_id: "job-sql-1".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 15,
        last_line: "Bearer SUPER_SECRET_SQL_START_LINE".into(),
        started_at: "2026-11-27T00:00:00Z".into(),
        expected_target_version: Some(
            "https://admin:SUPER_SECRET_SQL_START_TARGET@example.com/pkg-1.0".into(),
        ),
    }));
    drop(admission);

    let snap = package_job_snapshot().unwrap();
    let active = &snap.active["fixture"];
    assert!(!active.last_line.contains("SUPER_SECRET_SQL_START_LINE"));
    assert_eq!(
        active.expected_target_version.as_deref(),
        Some("https://[REDACTED]@example.com/pkg-1.0")
    );
    assert_eq!(
        get_package_job_info("fixture")
            .unwrap()
            .expected_target_version
            .as_deref(),
        Some("https://[REDACTED]@example.com/pkg-1.0")
    );

    // Raw SQLite row must never contain the unredacted secret
    let check_conn = Connection::open(&db_path).unwrap();
    let db_target: String = check_conn
        .query_row(
            "SELECT expected_target_version FROM package_lifecycle_jobs WHERE package_id='fixture'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!db_target.contains("SUPER_SECRET_SQL_START_TARGET"));
    assert_eq!(db_target, "https://[REDACTED]@example.com/pkg-1.0");

    // 2. set_package_job_info + SQLite snapshot merge must redact both fields
    let updated = set_package_job_info(PackageJobInfo {
        job_id: "job-sql-1".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 60,
        last_line: "Cookie: sid=SUPER_SECRET_SQL_SET_LINE".into(),
        started_at: "2026-11-27T00:00:00Z".into(),
        expected_target_version: Some("1.2 --token=SUPER_SECRET_SQL_SET_TARGET".into()),
    })
    .expect("sqlite active job updated");
    assert!(!updated.last_line.contains("SUPER_SECRET_SQL_SET_LINE"));
    assert_eq!(
        updated.expected_target_version.as_deref(),
        Some("1.2 --token=[REDACTED]")
    );

    let snap_after_set = package_job_snapshot().unwrap();
    assert!(!snap_after_set.active["fixture"]
        .last_line
        .contains("SUPER_SECRET_SQL_SET_LINE"));
    assert_eq!(
        snap_after_set.active["fixture"]
            .expected_target_version
            .as_deref(),
        Some("1.2 --token=[REDACTED]")
    );

    // 3. Even if JOBS.active holds raw unredacted values in memory, package_job_snapshot() /
    //    get_package_job_info() must never overwrite the sanitized SQLite row with unredacted data
    {
        let mut jobs = JOBS.lock().unwrap();
        let entry = jobs.active.get_mut("fixture").unwrap();
        entry.last_line = "password=SUPER_SECRET_SQL_MEM_LEAK".into();
        entry.expected_target_version =
            Some("https://admin:SUPER_SECRET_SQL_MEM_TARGET@example.com/v3".into());
    }
    let snap_defensive = package_job_snapshot().unwrap();
    assert!(!snap_defensive.active["fixture"]
        .last_line
        .contains("SUPER_SECRET_SQL_MEM_LEAK"));
    assert_eq!(
        snap_defensive.active["fixture"]
            .expected_target_version
            .as_deref(),
        Some("https://[REDACTED]@example.com/v3")
    );
    let info_defensive = get_package_job_info("fixture").unwrap();
    assert!(!info_defensive
        .last_line
        .contains("SUPER_SECRET_SQL_MEM_LEAK"));
    assert_eq!(
        info_defensive.expected_target_version.as_deref(),
        Some("https://[REDACTED]@example.com/v3")
    );

    // 4. finish_package_job_with_diagnostics redacts all fields in return value, snapshot, history, and SQLite
    let outcome = finish_package_job_with_diagnostics(
        "fixture",
        "update",
        false,
        Some(PackageJobFailure::TargetVerification),
        "job-sql-1",
        Some("verify --token=SUPER_SECRET_SQL_STAGE".into()),
        Some(1),
        Some("Authorization: Bearer SUPER_SECRET_SQL_SUMMARY".into()),
        Some("1.0 --token=SUPER_SECRET_SQL_FIN_TARGET".into()),
        Some("1.0 password=SUPER_SECRET_SQL_ACHIEVED".into()),
    )
    .expect("sqlite outcome returned");

    for (label, field) in [
        ("failed_stage", outcome.failed_stage.as_deref()),
        ("sanitized_summary", outcome.sanitized_summary.as_deref()),
        (
            "expected_target_version",
            outcome.expected_target_version.as_deref(),
        ),
        ("achieved_version", outcome.achieved_version.as_deref()),
    ] {
        let value = field.expect(label);
        assert!(
            !value.contains("SUPER_SECRET_"),
            "sqlite {label} leaked secret: {value:?}"
        );
        assert!(
            value.contains("[REDACTED]"),
            "sqlite {label} missing redaction marker: {value:?}"
        );
    }

    let snap_outcome = package_job_snapshot()
        .unwrap()
        .outcomes
        .remove("fixture")
        .expect("sqlite outcome in snapshot");
    assert_eq!(snap_outcome.job_id, outcome.job_id);
    assert_eq!(snap_outcome.failed_stage, outcome.failed_stage);
    assert_eq!(
        snap_outcome.expected_target_version,
        outcome.expected_target_version
    );
    assert_eq!(snap_outcome.achieved_version, outcome.achieved_version);
    assert_eq!(
        snap_outcome.sanitized_summary.as_deref(),
        Some("Authorization: [REDACTED]")
    );
    assert_eq!(get_package_job_outcome("fixture").unwrap(), snap_outcome);
    let hist_outcome = get_package_job_history_outcome("fixture", "job-sql-1")
        .unwrap()
        .expect("history outcome persisted");
    assert_eq!(hist_outcome, snap_outcome);

    let (db_stage, db_summary, db_expected, db_achieved): (String, String, String, String) =
        check_conn
            .query_row(
                "SELECT failed_stage, sanitized_summary, expected_target_version, achieved_version
                 FROM package_lifecycle_jobs WHERE package_id='fixture' AND job_id='job-sql-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
    for col in [&db_stage, &db_summary, &db_expected, &db_achieved] {
        assert!(!col.contains("SUPER_SECRET_"), "DB column leaked: {col:?}");
        assert!(col.contains("[REDACTED]"), "DB column unredacted: {col:?}");
    }

    // 5. Defense-in-depth on read_outcome: even a tampered DB row cannot leak through snapshot/history
    check_conn
        .execute(
            "UPDATE package_lifecycle_jobs
             SET expected_target_version='https://admin:SUPER_SECRET_TAMPER_EXP@example.com',
                 achieved_version='1.0 password=SUPER_SECRET_TAMPER_ACH',
                 failed_stage='stage password=SUPER_SECRET_TAMPER_STG',
                 sanitized_summary='Bearer SUPER_SECRET_TAMPER_SUM',
                 recovery_state='token=SUPER_SECRET_TAMPER_REC'
             WHERE package_id='fixture' AND job_id='job-sql-1'",
            [],
        )
        .unwrap();
    let tampered_snap = package_job_snapshot()
        .unwrap()
        .outcomes
        .remove("fixture")
        .unwrap();
    for field in [
        tampered_snap.expected_target_version.as_deref().unwrap(),
        tampered_snap.achieved_version.as_deref().unwrap(),
        tampered_snap.failed_stage.as_deref().unwrap(),
        tampered_snap.sanitized_summary.as_deref().unwrap(),
        tampered_snap.recovery_state.as_deref().unwrap(),
    ] {
        assert!(
            !field.contains("SUPER_SECRET_TAMPER_"),
            "tampered DB row leaked through snapshot: {field:?}"
        );
        assert!(field.contains("[REDACTED]"));
    }

    drop(check_conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_wave1a_r15_duplicate_json_keys_try_start_and_snapshot() {
    let name =
        "package_jobs::unit_tests::test_wave1a_r15_duplicate_json_keys_try_start_and_snapshot";
    if isolated_package_jobs_unit_test(name) {
        return;
    }
    let (root, db_path) = setup_package_jobs_unit_fixture();
    initialize_package_jobs(Connection::open(&db_path).unwrap()).unwrap();

    let api_key = concat!("api_", "key");
    let dup_last_line = r#"{"msg": "Authorization: Bearer DUP_START_LINE_R15", "msg": "ok"}"#;
    let dup_target =
        format!(r#"{{"config": {{"{api_key}": "DUP_START_TARGET_R15"}}, "config": {{}}}}"#);
    let dup_summary = r#"{"user": "admin:DUP_FINISH_SUM_R15", "user": "admin"}"#;

    let admission = af_runner::acquire_lifecycle_admission_lock(Some(&root)).unwrap();
    assert!(try_start_package_job(PackageJobInfo {
        job_id: "job-dup-r15".into(),
        package_id: "fixture".into(),
        action: "update".into(),
        status: "updating".into(),
        progress: 20,
        last_line: dup_last_line.into(),
        started_at: "2026-11-27T02:00:00Z".into(),
        expected_target_version: Some(dup_target),
    }));
    drop(admission);

    let info = get_package_job_info("fixture").expect("active job info");
    assert!(
        !info.last_line.contains("DUP_START_LINE_R15"),
        "get_package_job_info leaked duplicate-key last_line: {}",
        info.last_line
    );
    serde_json::from_str::<serde_json::Value>(&info.last_line).unwrap();
    let target = info.expected_target_version.as_deref().unwrap();
    assert!(
        !target.contains("DUP_START_TARGET_R15"),
        "get_package_job_info leaked duplicate-key expected_target_version: {target}"
    );
    serde_json::from_str::<serde_json::Value>(target).unwrap();

    let snap = package_job_snapshot().unwrap();
    assert!(!snap.active["fixture"]
        .last_line
        .contains("DUP_START_LINE_R15"));
    assert!(!snap.active["fixture"]
        .expected_target_version
        .as_deref()
        .unwrap()
        .contains("DUP_START_TARGET_R15"));

    let outcome = finish_package_job_with_diagnostics(
        "fixture",
        "update",
        false,
        Some(PackageJobFailure::Installer),
        "job-dup-r15",
        Some("installer".into()),
        Some(1),
        Some(dup_summary.into()),
        None,
        None,
    )
    .expect("outcome");
    let out_summary = outcome.sanitized_summary.as_deref().unwrap();
    assert!(
        !out_summary.contains("DUP_FINISH_SUM_R15"),
        "finish_package_job_with_diagnostics leaked duplicate-key summary: {out_summary}"
    );
    serde_json::from_str::<serde_json::Value>(out_summary).unwrap();

    let check_conn = Connection::open(&db_path).unwrap();
    let history = af_release::lifecycle::get_lifecycle_history(&check_conn, "fixture", 5).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].failure_category, "installer");
    assert!(!history[0]
        .expected_target_version
        .as_deref()
        .unwrap()
        .contains("DUP_START_TARGET_R15"));
    assert!(!history[0]
        .sanitized_summary
        .as_deref()
        .unwrap()
        .contains("DUP_FINISH_SUM_R15"));

    drop(check_conn);
    std::fs::remove_dir_all(root).unwrap();
}
