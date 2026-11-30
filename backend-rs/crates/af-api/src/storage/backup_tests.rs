use super::backup_uploads::{finalize_assembled_backup_upload, process_backup_chunk_upload_in_dir};
use super::backups::{
    authorize_backup_password, backup_maintenance_lock_path, backup_reauth_password,
    backup_restore_guidance, build_backup_overview, compute_file_sha256, delete_backup_in_dir,
    get_optimal_backup_window, is_valid_backup_filename, list_verified_backups_in_dir,
    percent_decode_header_utf8, query_optimal_backup_window_conn, read_verified_backup_checksum,
    remove_backup_generation, safe_backup_path, scan_backup_inventory,
    unique_backup_timestamp_slug, verify_backup_password, BackupDeleteError, BACKUP_REAUTH,
};
use crate::auth::AuthUser;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use chrono::Utc;
use rusqlite::params;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;

#[test]
fn encoded_headers_decode_utf8_without_form_encoding_rules() {
    for (encoded, expected) in [
        (
            "%E5%AA%92%E4%BD%93%2F%E7%94%B5%E5%BD%B1.mkv",
            "媒体/电影.mkv",
        ),
        (
            "%2Fmnt%2Fm%C3%A9dias%2F%C3%A9t%C3%A9.txt",
            "/mnt/médias/été.txt",
        ),
        ("gr%C3%B6%C3%9Fe.txt", "größe.txt"),
        ("a+b%20c%25.txt", "a+b c%.txt"),
        ("%2f%6d%6e%74", "/mnt"),
        ("", ""),
    ] {
        assert_eq!(
            percent_decode_header_utf8(encoded).as_deref(),
            Some(expected)
        );
        assert_eq!(
            percent_decode_header_utf8(&urlencoding::encode(expected)).as_deref(),
            Some(expected)
        );
    }
    for invalid in ["%FF", "%C3%28", "%ED%A0%80", "%C0%AF", "%", "%0", "%GG"] {
        assert_eq!(percent_decode_header_utf8(invalid), None, "{invalid}");
    }
}

#[test]
fn backup_reauth_prefers_json_utf8_then_encoded_then_legacy_headers() {
    let mut headers = HeaderMap::new();
    headers.insert("X-Reauth-Password", HeaderValue::from_static("legacy"));
    headers.insert(
        "X-Reauth-Password-Encoded",
        HeaderValue::from_static("m%C3%A9dias%2Bsecret"),
    );
    for password in ["密码 媒体", "été größe blåbær español", "a+% passphrase"] {
        let body = serde_json::to_vec(&serde_json::json!({"password": password})).unwrap();
        assert_eq!(
            backup_reauth_password(&headers, &body).as_deref(),
            Some(password)
        );
    }
    for body in [b"".as_slice(), b"{}", b"{\"password\":null}"] {
        assert_eq!(
            backup_reauth_password(&headers, body).as_deref(),
            Some("médias+secret")
        );
    }
    headers.insert("X-Reauth-Password-Encoded", HeaderValue::from_static("%FF"));
    assert_eq!(
        backup_reauth_password(&headers, b"").as_deref(),
        Some("legacy")
    );
    for password in [String::new(), "x".repeat(1025), "密".repeat(342)] {
        let body = serde_json::to_vec(&serde_json::json!({"password": password})).unwrap();
        assert_eq!(backup_reauth_password(&headers, &body), None);
    }
    let body = serde_json::to_vec(&serde_json::json!({"password": "x".repeat(1024)})).unwrap();
    assert_eq!(backup_reauth_password(&headers, &body).unwrap().len(), 1024);
    assert_eq!(backup_reauth_password(&HeaderMap::new(), b"{}"), None);
}

#[test]
fn backup_filename_and_path_reject_traversal() {
    let base = env::temp_dir();
    assert!(is_valid_backup_filename("aetherflow_2026-10-31.sqlite"));
    assert!(!is_valid_backup_filename("../backup.sqlite"));
    for name in ["../backup.sqlite", "nested/backup.sqlite", "", ".", ".."] {
        assert!(safe_backup_path(&base, name).is_err());
    }
    assert_eq!(
        safe_backup_path(&base, "backup.sqlite").unwrap(),
        base.join("backup.sqlite")
    );
}

#[test]
fn finalize_assembled_backup_upload_cleans_up_partial_file_when_manifest_write_fails() {
    let dir = env::temp_dir().join(format!("af-upload-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let clean_base = "uploaded_20261103.sqlite";
    let final_path = dir.join(clean_base);
    let temp_final = dir.join(format!("{}.uploading", clean_base));

    let conn = rusqlite::Connection::open(&temp_final).unwrap();
    conn.execute_batch("PRAGMA user_version = 7; CREATE TABLE t (id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(conn);

    let checksum = compute_file_sha256(&temp_final).unwrap();

    // Force manifest save to fail by pre-creating `<final_path>.manifest.json` as a directory
    let manifest_blocker = dir.join(format!("{}.manifest.json", clean_base));
    fs::create_dir_all(&manifest_blocker).unwrap();

    let err =
        finalize_assembled_backup_upload(&dir, clean_base, &temp_final, &final_path, &checksum)
            .expect_err("must fail when manifest sidecar cannot be written");
    assert!(
        err.to_string().contains("manifest"),
        "unexpected error: {}",
        err
    );

    assert!(
        !final_path.exists(),
        "activated backup file must be removed when companion write fails"
    );
    assert!(
        !temp_final.exists(),
        "temp uploading file must be removed when companion write fails"
    );
    assert!(
        !dir.join(format!("{}.sha256", clean_base)).exists(),
        "sha256 sidecar must be removed when companion write fails"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn finalize_assembled_backup_upload_preserves_existing_generation_when_overwrite_fails() {
    let dir = env::temp_dir().join(format!("af-upload-preserve-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let clean_base = "preserve_20261103.sqlite";
    let final_path = dir.join(clean_base);
    let first_temp = dir.join(format!("{}.uploading.1", clean_base));

    let first_conn = rusqlite::Connection::open(&first_temp).unwrap();
    first_conn
        .execute_batch(
            "PRAGMA user_version = 11; CREATE TABLE generation (marker TEXT); INSERT INTO generation VALUES ('original');",
        )
        .unwrap();
    drop(first_conn);
    let first_checksum = compute_file_sha256(&first_temp).unwrap();
    finalize_assembled_backup_upload(&dir, clean_base, &first_temp, &final_path, &first_checksum)
        .expect("initial generation must activate");

    let second_temp = dir.join(format!("{}.uploading.2", clean_base));
    let second_conn = rusqlite::Connection::open(&second_temp).unwrap();
    second_conn
        .execute_batch(
            "PRAGMA user_version = 12; CREATE TABLE generation (marker TEXT); INSERT INTO generation VALUES ('replacement');",
        )
        .unwrap();
    drop(second_conn);

    let wrong_checksum = "0".repeat(64);
    let overwrite_err = finalize_assembled_backup_upload(
        &dir,
        clean_base,
        &second_temp,
        &final_path,
        &wrong_checksum,
    );
    assert!(
        overwrite_err.is_err(),
        "mismatched checksum must fail activation"
    );

    let (verified, _manifest) = read_verified_backup_checksum(&dir, clean_base)
        .expect("original backup must remain verified");
    assert_eq!(verified.actual_sha256, first_checksum);
    let check_conn = rusqlite::Connection::open(&final_path).unwrap();
    let marker: String = check_conn
        .query_row("SELECT marker FROM generation LIMIT 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(marker, "original");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_verified_backup_checksum_never_regenerates_missing_or_mismatched_sidecars() {
    let dir = env::temp_dir().join(format!("af-readonly-verify-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let clean_base = "unverified_20261103.sqlite";
    let sqlite_path = dir.join(clean_base);
    let sha_path = dir.join(format!("{}.sha256", clean_base));

    let conn = rusqlite::Connection::open(&sqlite_path).unwrap();
    conn.execute_batch("PRAGMA user_version = 3; CREATE TABLE item (id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(conn);

    assert!(read_verified_backup_checksum(&dir, clean_base).is_err());
    assert!(
        !sha_path.exists(),
        "read-only verification must never synthesize a missing .sha256 sidecar"
    );

    let temp_stage = dir.join("staged.uploading");
    fs::copy(&sqlite_path, &temp_stage).unwrap();
    let valid_sum = compute_file_sha256(&temp_stage).unwrap();
    finalize_assembled_backup_upload(&dir, clean_base, &temp_stage, &sqlite_path, &valid_sum)
        .unwrap();

    let mut file = OpenOptions::new().append(true).open(&sqlite_path).unwrap();
    file.write_all(b"tampered-tail").unwrap();
    drop(file);

    let before_sidecar = fs::read_to_string(&sha_path).unwrap();
    assert!(read_verified_backup_checksum(&dir, clean_base).is_err());
    let after_sidecar = fs::read_to_string(&sha_path).unwrap();
    assert_eq!(before_sidecar, after_sidecar);

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn chunked_backup_upload_enforces_bounds_and_isolates_concurrent_sessions() {
    let dir = env::temp_dir().join(format!("af-chunk-sessions-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let source_sqlite = dir.join("source.sqlite");
    let conn = rusqlite::Connection::open(&source_sqlite).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 9; CREATE TABLE records (label TEXT); INSERT INTO records VALUES ('alpha-session');",
    )
    .unwrap();
    drop(conn);
    let full_bytes = fs::read(&source_sqlite).unwrap();
    let expected_sha = compute_file_sha256(&source_sqlite).unwrap();
    let split_at = full_bytes.len() / 2;
    let part_zero = full_bytes[..split_at].to_vec();
    let part_one = full_bytes[split_at..].to_vec();

    let backup_dir = dir.join("backups");
    fs::create_dir_all(&backup_dir).unwrap();
    let clean_base = "session_isolated.sqlite";

    let out_of_bounds_status = process_backup_chunk_upload_in_dir(
        &backup_dir,
        clean_base,
        2,
        2,
        None,
        Some("session_alpha"),
        None,
        &part_zero,
    )
    .unwrap_err()
    .0;
    assert_eq!(out_of_bounds_status, StatusCode::BAD_REQUEST);

    let first_resp = process_backup_chunk_upload_in_dir(
        &backup_dir,
        clean_base,
        0,
        2,
        Some(&expected_sha),
        Some("session_alpha"),
        Some((1, "jti-alpha")),
        &part_zero,
    )
    .unwrap();
    assert_eq!(first_resp["complete"], serde_json::json!(false));

    let mismatch_total_status = process_backup_chunk_upload_in_dir(
        &backup_dir,
        clean_base,
        1,
        3,
        Some(&expected_sha),
        Some("session_alpha"),
        Some((1, "jti-alpha")),
        &part_one,
    )
    .unwrap_err()
    .0;
    assert_eq!(mismatch_total_status, StatusCode::CONFLICT);

    let other_session_bad_bytes = vec![0u8; 64];
    let other_resp = process_backup_chunk_upload_in_dir(
        &backup_dir,
        clean_base,
        0,
        2,
        None,
        Some("session_beta"),
        Some((2, "jti-beta")),
        &other_session_bad_bytes,
    )
    .unwrap();
    assert_eq!(other_resp["complete"], serde_json::json!(false));

    let final_resp = process_backup_chunk_upload_in_dir(
        &backup_dir,
        clean_base,
        1,
        2,
        Some(&expected_sha),
        Some("session_alpha"),
        Some((1, "jti-alpha")),
        &part_one,
    )
    .unwrap();
    assert_eq!(final_resp["complete"], serde_json::json!(true));
    assert_eq!(final_resp["checksum"], serde_json::json!(expected_sha));

    let (verified, _manifest) = read_verified_backup_checksum(&backup_dir, clean_base)
        .expect("completed upload must verify");
    assert_eq!(verified.actual_sha256, expected_sha);

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn test_oauth_only_admin_backup_stepup_against_current_schema() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let _db_env_guard = crate::streaming_ext::tests::TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let tmp_dir =
        std::env::temp_dir().join(format!("af-oauth-backup-stepup-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir).unwrap();
    let db_file = tmp_dir.join("stepup.sqlite");

    let keys = ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"];
    let saved: Vec<(&str, Option<std::ffi::OsString>)> =
        keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
    for &k in &keys {
        std::env::set_var(k, &db_file);
    }

    af_db::init_db().expect("initialize the full schema");
    let now = Utc::now().timestamp();
    {
        let conn = af_db::get_conn().unwrap();
        let max_ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(max_ver, 30);
        conn.execute(
            "INSERT INTO users (id, username, role, password_hash, totp_enabled) VALUES (77, 'oauth-admin', 'admin', '', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO active_sessions (jti, user_id, ip_address, user_agent, expires_at, last_active, family_id)
             VALUES ('oauth-jti-fresh', 77, '127.0.0.1', 'TestUA', ?1, ?2, 'fam-77')",
            params![now + 3600, now],
        )
        .unwrap();
    }

    let admin = AuthUser {
        user_id: 77,
        username: "oauth-admin".to_string(),
        role: "admin".to_string(),
        jti: "oauth-jti-fresh".to_string(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };
    let mut headers = HeaderMap::new();
    headers.insert("X-Reauth-Confirm", HeaderValue::from_static("oauth"));

    // 1. Fresh authenticated OAuth session (<= 300s) with live active_sessions row succeeds
    assert!(authorize_backup_password(&admin, Some(now - 60), &headers, &[]).await);

    // 2. Stale authenticated OAuth session (> 300s) fails closed even if refreshed session is active
    assert!(!authorize_backup_password(&admin, Some(now - 301), &headers, &[]).await);

    // 3. Revoked/absent active_sessions row fails closed even with fresh auth_time
    let revoked_admin = AuthUser {
        jti: "oauth-jti-missing".to_string(),
        ..admin.clone()
    };
    assert!(!authorize_backup_password(&revoked_admin, Some(now - 10), &headers, &[]).await);

    // 4. Expired RFC3339 TEXT expires_at must fail closed (no SQLite TEXT > INTEGER affinity bypass),
    //    while fresh RFC3339 TEXT expires_at succeeds.
    {
        let conn = af_db::get_conn().unwrap();
        let future_rfc3339 = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        conn.execute(
            "INSERT INTO active_sessions (jti, user_id, ip_address, user_agent, expires_at, last_active, family_id)
             VALUES ('oauth-jti-expired-text', 77, '127.0.0.1', 'TestUA', '1970-01-01T00:00:00+00:00', ?1, 'fam-78'),
                    ('oauth-jti-fresh-text', 77, '127.0.0.1', 'TestUA', ?2, ?1, 'fam-79')",
            params![now, future_rfc3339],
        )
        .unwrap();
    }
    let expired_text_admin = AuthUser {
        jti: "oauth-jti-expired-text".to_string(),
        ..admin.clone()
    };
    assert!(!authorize_backup_password(&expired_text_admin, Some(now - 10), &headers, &[]).await);
    let fresh_text_admin = AuthUser {
        jti: "oauth-jti-fresh-text".to_string(),
        ..admin
    };
    assert!(authorize_backup_password(&fresh_text_admin, Some(now - 10), &headers, &[]).await);

    for (k, val) in saved {
        match val {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn backup_reauth_reserves_quota_atomically_under_concurrency() {
    let user_id: i64 = 999_881;
    if let Ok(mut state) = BACKUP_REAUTH.lock() {
        state.attempts.remove(&user_id);
    }
    let hash = bcrypt::hash("correct-horse-battery-staple", 4).expect("hash");

    // Launch 16 concurrent invalid password verifications; at most 10 may reserve a slot
    // and execute bcrypt, while all 16 fail closed and leave exactly 10 active attempts.
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for idx in 0..16 {
            let h = hash.clone();
            handles.push(s.spawn(move || {
                verify_backup_password(user_id, &format!("sess-{idx}"), "wrong-pass", &h)
            }));
        }
        for handle in handles {
            assert!(!handle.join().expect("thread join"));
        }
    });

    let active_after_burst = BACKUP_REAUTH
        .lock()
        .expect("lock")
        .attempts
        .get(&user_id)
        .map_or(0, Vec::len);
    assert_eq!(active_after_burst, 10);
    // Even the valid password is now rate-limited while 10 failures are active in the window.
    assert!(!verify_backup_password(
        user_id,
        "sess-valid",
        "correct-horse-battery-staple",
        &hash,
    ));

    // Clear one slot and verify a valid password check refunds its own temporary reservation.
    if let Ok(mut state) = BACKUP_REAUTH.lock() {
        if let Some(entries) = state.attempts.get_mut(&user_id) {
            entries.pop();
        }
    }
    assert!(verify_backup_password(
        user_id,
        "sess-valid-2",
        "correct-horse-battery-staple",
        &hash,
    ));
    let active_after_valid = BACKUP_REAUTH
        .lock()
        .expect("lock")
        .attempts
        .get(&user_id)
        .map_or(0, Vec::len);
    assert_eq!(active_after_valid, 9);

    if let Ok(mut state) = BACKUP_REAUTH.lock() {
        state.attempts.remove(&user_id);
    }
}

#[tokio::test]
async fn list_verified_backups_distinguishes_missing_dir_from_filesystem_errors() {
    let root = env::temp_dir().join(format!("af-list-backups-err-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();

    // Missing backup directory returns 200 [].
    let missing_resp = list_verified_backups_in_dir(&root.join("does-not-exist"));
    assert_eq!(missing_resp.status(), StatusCode::OK);
    let missing_body = axum::body::to_bytes(missing_resp.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(missing_body.as_ref(), b"[]");

    // Non-directory path triggers ENOTDIR and must return 500 instead of 200 [].
    let regular_file = root.join("not-a-dir");
    fs::write(&regular_file, b"content").unwrap();
    let err_resp = list_verified_backups_in_dir(&regular_file);
    assert_eq!(err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn get_optimal_backup_window_returns_internal_error_on_db_failure() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    // Missing settings row defaults cleanly to manual.
    let mem = rusqlite::Connection::open_in_memory().unwrap();
    mem.execute_batch(
        "CREATE TABLE settings (id INTEGER PRIMARY KEY, backup_schedule_mode TEXT, backup_next_run_at TEXT);
         CREATE TABLE metrics_history (id INTEGER PRIMARY KEY, timestamp TEXT, cpu_avg REAL, mem_used_gb REAL, mem_total_gb REAL);",
    )
    .unwrap();
    let defaulted = query_optimal_backup_window_conn(&mem).unwrap();
    assert_eq!(defaulted["mode"], "manual");
    assert_eq!(defaulted["running"], false);

    // Real SQLite error (missing settings table) must propagate rather than silently returning 200.
    let broken = rusqlite::Connection::open_in_memory().unwrap();
    assert!(query_optimal_backup_window_conn(&broken).is_err());

    crate::plugins::tests::ensure_shared_test_db();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute_batch("DROP TABLE settings;").unwrap();
    }
    let resp = get_optimal_backup_window().await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

struct BackupDir(std::path::PathBuf);

impl BackupDir {
    fn new() -> Self {
        let dir = env::temp_dir().join(format!("af-backup-manage-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Writes a verified backup this server made, whose manifest records `created_at`.
    fn add(&self, name: &str, created_at: &str) {
        self.import(name, "fixture");
        self.edit_manifest(name, |manifest| {
            manifest.created_at = created_at.to_string();
            manifest.imported_at = None;
        });
    }

    /// Writes a snapshot holding a `table`, staged as an upload would be.
    fn stage(&self, name: &str, table: &str) -> (std::path::PathBuf, String) {
        let staged = self.0.join(format!("{name}.{table}.uploading"));
        let conn = rusqlite::Connection::open(&staged).unwrap();
        conn.execute_batch(&format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY);"))
            .unwrap();
        drop(conn);
        let checksum = compute_file_sha256(&staged).unwrap();
        (staged, checksum)
    }

    /// Publishes an upload and returns its checksum.
    fn import(&self, name: &str, table: &str) -> String {
        let (staged, checksum) = self.stage(name, table);
        finalize_assembled_backup_upload(&self.0, name, &staged, &self.0.join(name), &checksum)
            .unwrap();
        checksum
    }

    fn manifest(&self, name: &str) -> af_runner::af_host::BackupManifest {
        let path = self.0.join(format!("{name}.manifest.json"));
        af_runner::af_host::BackupManifest::load_from_path(&path, true).unwrap()
    }

    fn edit_manifest(
        &self,
        name: &str,
        edit: impl FnOnce(&mut af_runner::af_host::BackupManifest),
    ) {
        let mut manifest = self.manifest(name);
        edit(&mut manifest);
        manifest
            .save_atomic(&self.0.join(format!("{name}.manifest.json")))
            .unwrap();
    }

    fn has_all_files(&self, name: &str) -> bool {
        ["", ".sha256", ".manifest.json", ".manifest.json.sha256"]
            .iter()
            .all(|suffix| self.0.join(format!("{name}{suffix}")).is_file())
    }

    fn add_corrupt(&self, name: &str) {
        fs::write(self.0.join(name), b"not a verified backup").unwrap();
    }

    fn lock(&self) -> std::path::PathBuf {
        self.0.join("maintenance.lock")
    }
}

impl Drop for BackupDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn backup_inventory_reports_version_kind_verification_and_skipped_files() {
    let dir = BackupDir::new();
    dir.add("aetherflow_a.sqlite", "2026-11-29T03:00:00Z");
    dir.add_corrupt("broken.sqlite");
    fs::write(dir.0.join("notes.txt"), b"ignored").unwrap();

    let inventory = scan_backup_inventory(&dir.0).unwrap();
    assert_eq!(inventory.skipped, 1);
    assert_eq!(inventory.backups.len(), 1);
    let item = serde_json::to_value(&inventory.backups[0]).unwrap();
    assert_eq!(item["filename"], "aetherflow_a.sqlite");
    assert_eq!(item["kind"], "sqlite-snapshot");
    assert_eq!(item["verified"], true);
    assert_eq!(item["timestamp"], "2026-11-29T03:00:00Z");
    assert!(item["app_version"].as_str().is_some_and(|v| !v.is_empty()));
    assert_eq!(item["checksum"].as_str().unwrap().len(), 64);

    let missing = scan_backup_inventory(&dir.0.join("absent")).unwrap();
    assert!(missing.backups.is_empty());
    assert_eq!(missing.skipped, 0);
}

#[test]
fn backup_overview_summarizes_inventory_schedule_retention_and_restore() {
    let dir = BackupDir::new();
    dir.add("aetherflow_newer.sqlite", "2026-11-30T03:00:00+00:00");
    dir.add("aetherflow_older.sqlite", "2026-11-28T03:00:00Z");
    dir.add_corrupt("broken.sqlite");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE settings (id INTEGER PRIMARY KEY, backup_schedule_mode TEXT, backup_next_run_at TEXT);
         INSERT INTO settings VALUES (1, 'manual', '');
         CREATE TABLE metrics_history (id INTEGER PRIMARY KEY, timestamp TEXT, cpu_avg REAL, mem_used_gb REAL, mem_total_gb REAL);",
    )
    .unwrap();

    // The scheduler creates `smart_backup_last_run` lazily; its absence is not an error.
    let overview = build_backup_overview(&conn, &dir.0).unwrap();
    assert_eq!(overview["directory"], dir.0.to_string_lossy().as_ref());
    assert_eq!(
        overview["retention"],
        serde_json::json!({"maxBackups": 10, "maxAgeDays": 7})
    );
    assert_eq!(overview["schedule"]["mode"], "manual");
    assert_eq!(overview["schedule"]["running"], false);
    assert!(overview["schedule"]["nextRunAt"].is_null());
    assert!(overview["schedule"]["lastRunAt"].is_null());
    assert!(overview["schedule"]["optimalWindow"]["optimal_hour"].is_number());
    assert_eq!(overview["totals"]["count"], 2);
    let sizes: u64 = ["aetherflow_newer.sqlite", "aetherflow_older.sqlite"]
        .iter()
        .map(|name| fs::metadata(dir.0.join(name)).unwrap().len())
        .sum();
    assert_eq!(overview["totals"]["bytes"], sizes);
    assert_eq!(overview["latest"]["filename"], "aetherflow_newer.sqlite");
    assert_eq!(overview["latest"]["timestamp"], "2026-11-30T03:00:00+00:00");
    assert_eq!(overview["skipped"], 1);
    assert!(overview["restore"]["steps"].as_array().unwrap().len() >= 4);

    conn.execute_batch(
        "ALTER TABLE settings ADD COLUMN smart_backup_last_run TEXT DEFAULT '';
         UPDATE settings SET backup_schedule_mode = 'smart', backup_next_run_at = '2026-12-01T03:00:00+00:00', smart_backup_last_run = '2026-11-30T03:00:05+00:00';",
    )
    .unwrap();
    let overview = build_backup_overview(&conn, &dir.0.join("empty")).unwrap();
    assert_eq!(overview["schedule"]["running"], true);
    assert_eq!(
        overview["schedule"]["nextRunAt"],
        "2026-12-01T03:00:00+00:00"
    );
    assert_eq!(
        overview["schedule"]["lastRunAt"],
        "2026-11-30T03:00:05+00:00"
    );
    assert_eq!(
        overview["totals"],
        serde_json::json!({"count": 0, "bytes": 0})
    );
    assert!(overview["latest"].is_null());

    let broken = rusqlite::Connection::open_in_memory().unwrap();
    assert!(build_backup_overview(&broken, &dir.0).is_err());
}

#[test]
fn restore_guidance_uses_the_documented_af_workflow_and_names_custom_directories() {
    let standard = backup_restore_guidance(std::path::Path::new("/var/lib/aetherflow/backups"));
    let command = standard["command"].as_str().unwrap();
    assert_eq!(
        command,
        "sudo af backup restore <backup-filename> --target-root / --allow-overwrite --confirm-destructive-restore --trusted-sqlite-uid \"$(id -u aetherflow)\" --trusted-sqlite-gid \"$(id -g aetherflow)\""
    );
    let steps = standard["steps"].as_array().unwrap();
    let ids: Vec<&str> = steps.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["verify", "preflight", "restore", "health", "recover"]);
    assert!(steps.iter().all(|step| {
        step["command"].as_str().unwrap().starts_with("sudo af ")
            && !step["command"].as_str().unwrap().contains("--backup-dir")
            && !step["description"].as_str().unwrap().is_empty()
    }));
    assert_eq!(steps[2]["command"], command);

    // `sudo` drops AETHERFLOW_BACKUP_DIR, so custom directories are explicit and shell-quoted.
    let custom = backup_restore_guidance(std::path::Path::new("/srv/af backups/it's"));
    assert!(custom["command"]
        .as_str()
        .unwrap()
        .contains("--backup-dir '/srv/af backups/it'\\''s' --target-root /"));
    assert!(custom["steps"][0]["command"]
        .as_str()
        .unwrap()
        .starts_with("sudo af backup verify <backup-filename> --backup-dir "));
}

#[test]
fn delete_backup_keeps_the_last_verified_backup() {
    let dir = BackupDir::new();
    let lock = dir.lock();
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "absent.sqlite", None),
        Err(BackupDeleteError::NotFound)
    ));
    dir.add("keep.sqlite", "2026-11-30T03:00:00Z");
    dir.add_corrupt("broken.sqlite");
    // An unverifiable file is not a remaining backup.
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "keep.sqlite", None),
        Err(BackupDeleteError::LastBackup)
    ));
    assert!(dir.0.join("keep.sqlite").exists());
    // Files without a verifiable checksum sidecar are left for the operator to inspect.
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "broken.sqlite", None),
        Err(BackupDeleteError::Integrity(_))
    ));

    dir.add("extra.sqlite", "2026-11-29T03:00:00Z");
    delete_backup_in_dir(&dir.0, &lock, "extra.sqlite", None).unwrap();
    for suffix in ["", ".sha256", ".manifest.json", ".manifest.json.sha256"] {
        assert!(
            !dir.0.join(format!("extra.sqlite{suffix}")).exists(),
            "{suffix}"
        );
    }
    assert!(dir.0.join("keep.sqlite").exists());
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "keep.sqlite", None),
        Err(BackupDeleteError::LastBackup)
    ));
}

#[tokio::test]
async fn delete_backup_route_validates_authorizes_and_writes_an_audit_entry() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    use tower::ServiceExt;
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let dir = BackupDir::new();
    env::set_var("AETHERFLOW_BACKUP_DIR", &dir.0);
    dir.add("first.sqlite", "2026-11-30T03:00:00Z");
    dir.add("second.sqlite", "2026-11-29T03:00:00Z");
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO users (id, username, role) VALUES (821, 'backup-admin', 'admin'), (822, 'backup-member', 'user')",
            [],
        )
        .unwrap();
    }
    let (admin, _) = crate::auth::create_standard_jwt(821, &HeaderMap::new()).unwrap();
    let (member, _) = crate::auth::create_standard_jwt(822, &HeaderMap::new()).unwrap();
    let app = crate::routes::build_router();
    let call = |method: &str, path: &str, token: &str| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(format!("/api/v1/admin/backup/{path}"))
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
            (status, body)
        }
    };

    let (status, body) = call("GET", "overview", &admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totals"]["count"], 2);
    assert_eq!(body["latest"]["filename"], "first.sqlite");

    let (status, _) = call("DELETE", "first.sqlite", &member).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for invalid in ["first.sqlite.sha256", "overview.db", "..%2Ffirst.sqlite"] {
        let (status, body) = call("DELETE", invalid, &admin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}: {body}");
    }
    let (status, _) = call("DELETE", "missing.sqlite", &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = call("DELETE", "second.sqlite", &admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["filename"], "second.sqlite");
    assert!(!dir.0.join("second.sqlite").exists());

    let (status, body) = call("DELETE", "first.sqlite", &admin).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "LAST_BACKUP", "{body}");
    assert!(dir.0.join("first.sqlite").exists());

    let audited: Vec<(i64, String)> = {
        let conn = af_db::get_conn().unwrap();
        let mut statement = conn
            .prepare("SELECT user_id, target_id FROM admin_audit_log WHERE action = 'backup_delete' AND target_type = 'backup'")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        rows
    };
    assert_eq!(audited, vec![(821, "second.sqlite".to_string())]);

    let (status, list) = call("GET", "list", &admin).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["verified"], true);
}

fn manual_schedule_conn() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE settings (id INTEGER PRIMARY KEY, backup_schedule_mode TEXT, backup_next_run_at TEXT);
         INSERT INTO settings VALUES (1, 'manual', '');
         CREATE TABLE metrics_history (id INTEGER PRIMARY KEY, timestamp TEXT, cpu_avg REAL, mem_used_gb REAL, mem_total_gb REAL);",
    )
    .unwrap();
    conn
}

/// The identity the delete path captures after verifying a file.
fn generation_of(path: &std::path::Path) -> af_runner::af_host::BackupGeneration {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path).unwrap();
    af_runner::af_host::BackupGeneration {
        device: metadata.dev(),
        inode: metadata.ino(),
        sha256: compute_file_sha256(path).unwrap(),
    }
}

#[test]
fn delete_backup_removes_only_the_generation_that_was_verified_or_confirmed() {
    let dir = BackupDir::new();
    let lock = dir.lock();
    dir.add("keep.sqlite", "2026-11-30T03:00:00Z");
    dir.add("nightly.sqlite", "2026-11-29T03:00:00Z");
    let verified = generation_of(&dir.0.join("nightly.sqlite"));

    // An upload publishes a new generation after the old one was verified.
    let replacement = dir.import("nightly.sqlite", "replacement");
    assert_ne!(replacement, verified.sha256);
    assert!(matches!(
        remove_backup_generation(&dir.0, "nightly.sqlite", &verified),
        Err(BackupDeleteError::Changed)
    ));
    assert!(dir.has_all_files("nightly.sqlite"));

    // Same content in a different file is also a different generation.
    let current = generation_of(&dir.0.join("nightly.sqlite"));
    let copy = dir.0.join("copy.tmp");
    fs::copy(dir.0.join("nightly.sqlite"), &copy).unwrap();
    fs::rename(&copy, dir.0.join("nightly.sqlite")).unwrap();
    assert!(matches!(
        remove_backup_generation(&dir.0, "nightly.sqlite", &current),
        Err(BackupDeleteError::Changed)
    ));
    assert!(dir.has_all_files("nightly.sqlite"));

    // The checksum the administrator confirmed no longer matches the published file.
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "nightly.sqlite", Some(&verified.sha256)),
        Err(BackupDeleteError::Changed)
    ));
    assert!(dir.has_all_files("nightly.sqlite"));
    delete_backup_in_dir(
        &dir.0,
        &lock,
        "nightly.sqlite",
        Some(&replacement.to_ascii_uppercase()),
    )
    .unwrap();
    assert!(!dir.0.join("nightly.sqlite").exists());
}

#[test]
fn upload_publication_waits_for_the_maintenance_lock_delete_holds() {
    let dir = BackupDir::new();
    dir.add("nightly.sqlite", "2026-11-29T03:00:00Z");
    let original = compute_file_sha256(&dir.0.join("nightly.sqlite")).unwrap();
    let (staged, replacement) = dir.stage("nightly.sqlite", "replacement");

    // The delete route and upload publication resolve the same lock.
    let lock_path = backup_maintenance_lock_path(&dir.0);
    let held = af_runner::af_host::HostMaintenanceLockGuard::acquire(
        &lock_path,
        std::time::Duration::from_secs(10),
    )
    .unwrap();
    std::thread::scope(|scope| {
        let upload = scope.spawn(|| {
            finalize_assembled_backup_upload(
                &dir.0,
                "nightly.sqlite",
                &staged,
                &dir.0.join("nightly.sqlite"),
                &replacement,
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!upload.is_finished(), "publication ignored the lock");
        let (verified, _) = read_verified_backup_checksum(&dir.0, "nightly.sqlite").unwrap();
        assert_eq!(verified.actual_sha256, original);
        drop(held);
        upload.join().unwrap().unwrap();
    });
    let (verified, _) = read_verified_backup_checksum(&dir.0, "nightly.sqlite").unwrap();
    assert_eq!(verified.actual_sha256, replacement);
}

#[test]
fn files_the_inventory_hides_are_never_deleted_and_never_count_as_backups() {
    let dir = BackupDir::new();
    let lock = dir.lock();

    // A checksum-only legacy file is hidden, so it stays even when it is the only file.
    let (staged, _) = dir.stage("legacy.sqlite", "legacy");
    let legacy = dir.0.join("legacy.sqlite");
    fs::rename(staged, &legacy).unwrap();
    af_runner::af_host::write_sha256_sidecar(&legacy).unwrap();
    assert!(scan_backup_inventory(&dir.0).unwrap().backups.is_empty());
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "legacy.sqlite", None),
        Err(BackupDeleteError::Integrity(_))
    ));
    assert!(legacy.exists());

    // A temporary name is not a backup even with a complete, verifiable sidecar set.
    dir.add("real.sqlite", "2026-11-30T03:00:00Z");
    dir.add("source.sqlite", "2026-11-29T03:00:00Z");
    fs::copy(
        dir.0.join("source.sqlite"),
        dir.0.join("project.tmp.sqlite"),
    )
    .unwrap();
    let mut manifest = dir.manifest("source.sqlite");
    manifest.primary_artifact = "project.tmp.sqlite".to_string();
    manifest.entries[0].relative_path = "project.tmp.sqlite".to_string();
    manifest
        .sqlite_snapshot
        .as_mut()
        .unwrap()
        .snapshot_relative_path = "project.tmp.sqlite".to_string();
    manifest
        .save_atomic(&dir.0.join("project.tmp.sqlite.manifest.json"))
        .unwrap();
    af_runner::af_host::write_sha256_sidecar(&dir.0.join("project.tmp.sqlite")).unwrap();
    assert!(read_verified_backup_checksum(&dir.0, "project.tmp.sqlite").is_ok());

    let inventory = scan_backup_inventory(&dir.0).unwrap();
    let mut listed: Vec<&str> = inventory
        .backups
        .iter()
        .map(|backup| backup.filename.as_str())
        .collect();
    listed.sort_unstable();
    assert_eq!(listed, ["real.sqlite", "source.sqlite"]);
    assert_eq!(inventory.skipped, 2);
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "project.tmp.sqlite", None),
        Err(BackupDeleteError::Integrity(_))
    ));
    assert!(dir.has_all_files("project.tmp.sqlite"));
    // The hidden files do not count towards the last-backup guard.
    delete_backup_in_dir(&dir.0, &lock, "source.sqlite", None).unwrap();
    assert!(matches!(
        delete_backup_in_dir(&dir.0, &lock, "real.sqlite", None),
        Err(BackupDeleteError::LastBackup)
    ));

    // Everything listed can be named by an upload, and nothing hidden can.
    for name in [
        "other.tmp.sqlite",
        "x.staging.sqlite",
        ".hidden.sqlite",
        "_x.sqlite",
        "a..b.sqlite",
    ] {
        let error =
            process_backup_chunk_upload_in_dir(&dir.0, name, 0, 1, None, None, None, b"payload")
                .unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST, "{name}");
        assert!(!dir.0.join(name).exists(), "{name}");
    }
}

#[test]
fn imported_backups_hide_source_metadata_and_are_never_the_latest_backup() {
    let dir = BackupDir::new();
    dir.add("local.sqlite", "2026-11-01T03:00:00Z");
    dir.import("imported.sqlite", "imported");

    let inventory = scan_backup_inventory(&dir.0).unwrap();
    let find = |name: &str| {
        let backup = inventory
            .backups
            .iter()
            .find(|backup| backup.filename == name)
            .unwrap();
        serde_json::to_value(backup).unwrap()
    };
    let imported = find("imported.sqlite");
    assert!(imported["app_version"].is_null(), "{imported}");
    assert!(imported["created_at"].is_null(), "{imported}");
    assert_eq!(imported["imported_at"], imported["timestamp"]);
    assert!(imported["imported_at"]
        .as_str()
        .is_some_and(|v| !v.is_empty()));
    let local = find("local.sqlite");
    assert_eq!(local["created_at"], "2026-11-01T03:00:00Z");
    assert!(local["imported_at"].is_null(), "{local}");
    assert!(local["app_version"].is_string(), "{local}");

    // The import is newer than the local snapshot, but is not the latest backup.
    let overview = build_backup_overview(&manual_schedule_conn(), &dir.0).unwrap();
    assert_eq!(overview["totals"]["count"], 2);
    assert_eq!(overview["latest"]["filename"], "local.sqlite");

    // Uploading an identical copy keeps the metadata this server already verified.
    let copy = dir.0.join("local.copy.uploading");
    fs::copy(dir.0.join("local.sqlite"), &copy).unwrap();
    let checksum = compute_file_sha256(&copy).unwrap();
    finalize_assembled_backup_upload(
        &dir.0,
        "local.sqlite",
        &copy,
        &dir.0.join("local.sqlite"),
        &checksum,
    )
    .unwrap();
    let kept = dir.manifest("local.sqlite");
    assert_eq!(kept.created_at, "2026-11-01T03:00:00Z");
    assert_eq!(kept.imported_at, None);

    // Different content under the same name is an import.
    dir.import("local.sqlite", "other");
    assert!(dir.manifest("local.sqlite").imported_at.is_some());
    let overview = build_backup_overview(&manual_schedule_conn(), &dir.0).unwrap();
    assert!(overview["latest"].is_null(), "{overview}");
}

#[test]
fn unique_backup_timestamp_slug_disambiguates_same_second_collisions() {
    let dir = BackupDir::new();
    let base = "20261130_213544";
    assert_eq!(unique_backup_timestamp_slug(&dir.0, base), base);

    dir.add(&format!("aetherflow_{base}.sqlite"), "2026-11-30T21:35:44Z");
    let second = unique_backup_timestamp_slug(&dir.0, base);
    assert_eq!(second, format!("{base}_1"));
    assert!(is_valid_backup_filename(&format!(
        "aetherflow_{second}.sqlite"
    )));

    dir.add(
        &format!("aetherflow_{second}.sqlite"),
        "2026-11-30T21:35:44Z",
    );
    let third = unique_backup_timestamp_slug(&dir.0, base);
    assert_eq!(third, format!("{base}_2"));
}
