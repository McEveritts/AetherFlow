use super::super::*;
use super::fixture;

#[test]
fn test_persisting_lifecycle_outcome_sanitizes_credentials_and_secrets() {
    let (root, _, _database, mut conn) = fixture();
    let lease = admit_job_with_target(
        &mut conn,
        "testpkg",
        "job-secret-1",
        "update",
        "2026-11-08T12:00:00Z",
        &[],
        Some("password:secret"),
    )
    .unwrap();

    finish_job_with_diagnostics(
        &conn,
        "testpkg",
        "job-secret-1",
        "update",
        false,
        LifecycleJobDiagnostics {
            failure_category: "configuration",
            failed_stage: Some("install_stage"),
            exit_code: Some(1),
            sanitized_summary: Some("password='prefix\nPERSISTED_QUOTE_CANARY' curl -u operator:\" PERSISTED_QUOTE_CANARY\" --verbose; failed connecting with Bearer supersecret and curl -u admin:hunter2 https://example.com"),
            expected_target_version: Some("password:secret"),
            achieved_version: Some("0.9.0"),
            ..Default::default()
        },
    )
    .unwrap();

    let history = get_lifecycle_history(&conn, "testpkg", 10).unwrap();
    assert_eq!(history.len(), 1);
    let record = &history[0];

    let summary = record.sanitized_summary.as_deref().unwrap();
    assert!(summary.contains("[REDACTED]"));
    assert!(!summary.contains("supersecret"));
    assert!(!summary.contains("hunter2"));
    assert!(!summary.contains("PERSISTED_QUOTE_CANARY"));

    let expected = record.expected_target_version.as_deref().unwrap();
    assert!(expected.contains("[REDACTED]"));
    assert!(!expected.contains("password:secret"));

    drop(lease);
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_wave22_scalar_redaction() {
    let cases = [
        "Cookie: session=CANARY_COOKIE",
        "Set-Cookie: sid=CANARY_COOKIE; HttpOnly",
        "session=CANARY_SESSION",
        "session_id=CANARY_SESSION",
        "cookie=CANARY_COOKIE",
        r#"{"webhook_url":"https://example.test/CANARY_HOOK"}"#,
        r#"{"webhook":"CANARY_WEBHOOK"}"#,
        "webhook_secret=CANARY_HOOK",
        "pass=CANARY_PASSWORD",
        r#"{"pass":"CANARY_PASSWORD"}"#,
        "db_pass=CANARY_PASSWORD",
        "Proxy-Authorization: Basic CANARY_PROXY",
        "X-Api-Key: CANARY_API_KEY",
        "X-Auth-Token: CANARY_AUTH_TOKEN",
        "Authorization: Bearer CANARY_AUTH",
        "\"Cookie: session=CANARY_COOKIE\"",
    ];

    for c in cases {
        let redacted = sanitize_persisted_lifecycle_text(c);
        assert!(
            !redacted.contains("CANARY_"),
            "Redacted output for '{c}' still contains CANARY_: '{redacted}'"
        );
        assert!(
            redacted.contains("[REDACTED]"),
            "Redacted output for '{c}' must contain [REDACTED]: '{redacted}'"
        );
    }

    // Verify preservation of non-secret prose/keys
    let preserved = r#"{"bypass": true, "status": "passed"}"#;
    assert_eq!(sanitize_persisted_lifecycle_text(preserved), preserved);

    let prose = "compass heading is north and bypass compression";
    assert_eq!(sanitize_persisted_lifecycle_text(prose), prose);
}

#[test]
fn test_w25_escape_aware_scalar_and_unicode_keys() {
    let exact = [
        ("password=SENTINEL", "password=[REDACTED]"),
        ("password=[REDACTED]SENTINEL", "password=[REDACTED]"),
        (
            "curl --password [REDACTED]SENTINEL --verbose",
            "curl --password [REDACTED] --verbose",
        ),
        (
            "curl -uoperator:SENTINEL https://example.invalid",
            "curl -u[REDACTED] https://example.invalid",
        ),
        (r#"{"password":123456789}"#, r#"{"password":"[REDACTED]"}"#),
        ("password:'SENTINEL'", "password:[REDACTED]"),
        (
            r"curl --password prefix\ SENTINEL --verbose",
            "curl --password [REDACTED] --verbose",
        ),
        ("password=already,SENTINEL", "password=[REDACTED]"),
        (
            r"curl --password $'SENTINEL' https://example.invalid",
            "curl --password [REDACTED] https://example.invalid",
        ),
        (
            r#"curl --password $"SENTINEL" https://example.invalid"#,
            "curl --password [REDACTED] https://example.invalid",
        ),
        (
            r#"curl --password prefix"SENTINEL" https://example.invalid"#,
            "curl --password [REDACTED] https://example.invalid",
        ),
        (
            r"curl --password prefix'SENTINEL' https://example.invalid",
            "curl --password [REDACTED] https://example.invalid",
        ),
        (
            r"curl --user operator:prefix\ SENTINEL https://example.invalid",
            "curl --user [REDACTED] https://example.invalid",
        ),
        (r"password=prefix\;SENTINEL", "password=[REDACTED]"),
        (r"password=prefix\\;SENTINEL", "password=[REDACTED]"),
        (
            r#"{"command":"curl --password prefix\\ SENTINEL --verbose"}"#,
            r#"{"command":"curl --password [REDACTED] --verbose"}"#,
        ),
        (
            r#"{"command":"curl --password prefix\ SENTINEL --verbose"}"#,
            r#"{"command":"curl --password [REDACTED] --verbose"}"#,
        ),
        (
            r#"{"pass\u0077ord":"SENTINEL"}"#,
            r#"{"password":[REDACTED]}"#,
        ),
        (
            r#"{"pass\\u0077ord":"SENTINEL"}"#,
            r#"{"password":[REDACTED]}"#,
        ),
    ];
    for (sample, expected) in exact {
        let out = sanitize_persisted_lifecycle_text(sample);
        assert_eq!(out, expected, "sample={sample}");
        assert!(!out.contains("SENTINEL"), "{out}");
        assert!(!out.contains("123456789"), "{out}");
        assert_eq!(
            sanitize_persisted_lifecycle_text(&out),
            out,
            "idempotent: {sample}"
        );
        if sample.contains("--verbose") {
            assert!(out.contains("--verbose"), "{out}");
        }
        if sample.contains("https://example.invalid") {
            assert!(out.contains("https://example.invalid"), "{out}");
        }
        if expected.starts_with(r#"{"command""#) || expected.starts_with(r#"{"password":""#) {
            serde_json::from_str::<serde_json::Value>(&out)
                .unwrap_or_else(|err| panic!("json {err}: {out}"));
        }
    }

    let containers = [
        r#"{"Credentials":{"plain":"SENTINEL"}}"#,
        r#"{"credentials":{"a":{"b":{"c":{"plain":"SENTINEL"}}}}}"#,
        r#"{"credentials":[{"a":[{"plain":"SENTINEL"}]}]}"#,
    ];
    for sample in containers {
        let out = sanitize_persisted_lifecycle_text(sample);
        assert!(!out.contains("SENTINEL"), "{sample} -> {out}");
        assert!(!out.contains("plain"), "{sample} -> {out}");
        assert!(out.contains("[REDACTED]"), "{out}");
        assert_eq!(sanitize_persisted_lifecycle_text(&out), out, "{out}");
    }

    let header = r#"curl -H \"Cookie: sid=\"SENTINEL\"\" https://example.invalid"#;
    let header_out = sanitize_persisted_lifecycle_text(header);
    assert!(!header_out.contains("SENTINEL"), "{header_out}");
    assert!(
        header_out.contains("https://example.invalid"),
        "{header_out}"
    );
    assert!(header_out.contains("[REDACTED]"), "{header_out}");
    assert_eq!(sanitize_persisted_lifecycle_text(&header_out), header_out);

    let kept = r#"{"na\u006de":"visible"}"#;
    assert_eq!(sanitize_persisted_lifecycle_text(kept), kept);
}

#[test]
fn test_wave1a_crate01_utf8_escape_boundaries_never_panic() {
    let exact_cases = [
        ("password=\\é", "password=[REDACTED]"),
        ("password=\\\\é", "password=[REDACTED]"),
        ("password=\\é next=ok", "password=[REDACTED] next=ok"),
        ("password=\\中", "password=[REDACTED]"),
        ("password=\\🚀", "password=[REDACTED]"),
        (
            "password=prefix\\éSECRET_TAIL --verbose",
            "password=[REDACTED] --verbose",
        ),
        (
            "password=\"\\éSECRET_TAIL\" --verbose",
            "password=[REDACTED] --verbose",
        ),
        (
            "password='\\🚀SECRET_TAIL' --verbose",
            "password=[REDACTED] --verbose",
        ),
        (
            r#"password=\"\éSECRET_TAIL\" --verbose"#,
            "password=[REDACTED] --verbose",
        ),
        (
            "curl --password \\🚀SECRET_TAIL --verbose",
            "curl --password [REDACTED] --verbose",
        ),
        (
            "curl --user admin:\\éSECRET_TAIL https://example.invalid",
            "curl --user [REDACTED] https://example.invalid",
        ),
    ];

    for (sample, expected) in exact_cases {
        let persisted = sanitize_persisted_lifecycle_text(sample);
        assert_eq!(persisted, expected, "persisted sample={sample:?}");
        assert!(!persisted.contains("SECRET_TAIL"), "{persisted}");
        assert_eq!(
            sanitize_persisted_lifecycle_text(&persisted),
            persisted,
            "persisted idempotency: {sample:?}"
        );

        let projected = diagnostic_projection::redact_secrets(sample);
        assert_eq!(projected, expected, "projected sample={sample:?}");
        assert!(!projected.contains("SECRET_TAIL"), "{projected}");
        assert_eq!(
            diagnostic_projection::redact_secrets(&projected),
            projected,
            "projected idempotency: {sample:?}"
        );
    }

    let structured_utf8_cases = [
        r#"{"password":"prefix\\éSECRET_TAIL"}"#,
        r#"{"pass\u0077ord":"\\🚀SECRET_TAIL"}"#,
        "password={\"nested\":\"\\éSECRET_TAIL\"} --verbose",
        "token=[\\🚀,\"\\éSECRET_TAIL\"] --verbose",
        "Cookie: sid=\\éSECRET_TAIL",
        "curl -H \"Cookie: sid=\\\"\\éSECRET_TAIL\\\"\" https://example.invalid",
        r#"curl -H \\"Cookie: sid=\"\éSECRET_TAIL\" --verbose"#,
    ];
    for sample in structured_utf8_cases {
        let persisted = sanitize_persisted_lifecycle_text(sample);
        assert!(
            !persisted.contains("SECRET_TAIL"),
            "persisted leaked for {sample:?} -> {persisted:?}"
        );
        assert!(
            persisted.contains("[REDACTED]"),
            "persisted missing marker for {sample:?} -> {persisted:?}"
        );
        assert_eq!(sanitize_persisted_lifecycle_text(&persisted), persisted);

        let projected = diagnostic_projection::redact_secrets(sample);
        assert!(
            !projected.contains("SECRET_TAIL"),
            "projected leaked for {sample:?} -> {projected:?}"
        );
        assert!(
            projected.contains("[REDACTED]"),
            "projected missing marker for {sample:?} -> {projected:?}"
        );
        assert_eq!(diagnostic_projection::redact_secrets(&projected), projected);
    }

    // Verify full persistence path (`finish_job_with_diagnostics`) does not panic on `\ + UTF-8`.
    let (root, _, _database, mut conn) = fixture();
    let lease = admit_job_with_target(
        &mut conn,
        "utf8pkg",
        "job-utf8-1",
        "update",
        "2026-11-26T12:00:00Z",
        &[],
        Some("password=\\éSECRET_TARGET"),
    )
    .unwrap();
    finish_job_with_diagnostics(
        &conn,
        "utf8pkg",
        "job-utf8-1",
        "update",
        false,
        LifecycleJobDiagnostics {
            failure_category: "installer",
            failed_stage: Some("token=\\🚀SECRET_STAGE"),
            exit_code: Some(1),
            sanitized_summary: Some("stderr: password=\\éSECRET_SUMMARY --verbose"),
            expected_target_version: Some("password=\\中SECRET_EXPECTED"),
            achieved_version: Some("0.9.0"),
            ..Default::default()
        },
    )
    .unwrap();
    let history = get_lifecycle_history(&conn, "utf8pkg", 10).unwrap();
    assert_eq!(history.len(), 1);
    assert!(!history[0]
        .sanitized_summary
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_SUMMARY"));
    assert!(!history[0]
        .failed_stage
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_STAGE"));
    assert!(!history[0]
        .expected_target_version
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_EXPECTED"));
    assert!(!history[0]
        .expected_target_version
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_TARGET"));
    let job_expected: Option<String> = conn
        .query_row(
            "SELECT expected_target_version FROM package_lifecycle_jobs WHERE package_id='utf8pkg' AND job_id='job-utf8-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!job_expected
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_EXPECTED"));
    assert!(!job_expected
        .as_deref()
        .unwrap_or("")
        .contains("SECRET_TARGET"));
    drop(lease);
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}
