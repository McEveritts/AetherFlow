use super::backup_uploads::finalize_assembled_backup_upload;
use super::backups::{
    authorize_backup_password, compute_file_sha256, delete_backup_in_dir, is_valid_backup_filename,
    read_verified_backup_checksum, safe_backup_path, verify_backup_password, BackupDeleteError,
    BACKUP_REAUTH,
};
use crate::auth::AuthUser;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use chrono::Utc;
use rusqlite::params;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;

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
async fn test_oauth_only_admin_backup_stepup_against_current_schema() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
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
        assert_eq!(max_ver, 32);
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

#[tokio::test]
async fn backup_routes_keep_their_wire_format() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    crate::plugins::tests::ensure_shared_test_db();
    let dir = BackupDir::new();
    env::set_var("AETHERFLOW_BACKUP_DIR", &dir.0);
    dir.add("first.sqlite", "2026-01-01T00:00:00+00:00");
    let imported = dir.import("import.sqlite", "imported");
    async fn read(response: axum::response::Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    let (_, list) = read(super::get_backups_list().await).await;
    let find = |name: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|row| row["filename"] == name)
            .unwrap()
    };
    let first = find("first.sqlite");
    assert_eq!(
        *first,
        serde_json::json!({
            "filename": "first.sqlite",
            "size": first["size"].as_i64().unwrap(),
            "timestamp": "2026-01-01T00:00:00+00:00",
            "checksum": compute_file_sha256(&dir.0.join("first.sqlite")).unwrap(),
            "app_version": first["app_version"].as_str().unwrap(),
            "kind": "sqlite-snapshot",
            "verified": true,
            "created_at": "2026-01-01T00:00:00+00:00",
            "imported_at": null,
        })
    );
    let import = find("import.sqlite");
    assert_eq!(import["checksum"], imported);
    assert_eq!(import["app_version"], serde_json::Value::Null);
    assert_eq!(import["created_at"], serde_json::Value::Null);
    assert_eq!(import["imported_at"], import["timestamp"]);

    let window = |body: &serde_json::Value| {
        let window = body["optimal_window"].as_object().unwrap().clone();
        assert_eq!(window.len(), 10, "{body}");
        serde_json::Value::Object(window)
    };
    let (_, schedule) = read(super::get_optimal_backup_window().await).await;
    assert_eq!(
        schedule,
        serde_json::json!({
            "mode": "manual", "running": false, "optimal_window": window(&schedule),
        })
    );
    for (mode, running) in [("smart", true), ("manual", false)] {
        let (status, saved) =
            read(super::set_backup_schedule(axum::Json(serde_json::json!({ "mode": mode }))).await)
                .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let next_run = saved["next_backup_at"].as_str().unwrap();
        assert_eq!(next_run.is_empty(), !running, "{saved}");
        assert_eq!(
            saved,
            serde_json::json!({
                "message": "Backup schedule mode updated", "mode": mode, "running": running,
                "optimal_window": window(&saved), "next_backup_at": next_run,
            })
        );

        let (_, overview) = read(super::get_backup_overview().await).await;
        assert_eq!(
            overview,
            serde_json::json!({
                "directory": dir.0.to_string_lossy(),
                "retention": {"maxBackups": 10, "maxAgeDays": 7},
                "schedule": {
                    "mode": mode, "optimalWindow": window(&saved), "running": running,
                    "nextRunAt": running.then_some(next_run), "lastRunAt": null,
                },
                "totals": {
                    "count": 2,
                    "bytes": first["size"].as_i64().unwrap() + import["size"].as_i64().unwrap(),
                },
                "latest": {
                    "filename": "first.sqlite", "timestamp": "2026-01-01T00:00:00+00:00",
                    "size": first["size"],
                },
                "skipped": 0,
                "restore": overview["restore"],
            })
        );
        assert_eq!(overview["restore"]["steps"].as_array().unwrap().len(), 5);
        assert_eq!(
            overview["restore"]["steps"][2]["command"],
            overview["restore"]["command"]
        );
    }
    for body in [
        serde_json::json!({}),
        serde_json::json!({"mode": "weekly"}),
        serde_json::json!({"mode": 1}),
        serde_json::json!([]),
    ] {
        let (status, error) = read(super::set_backup_schedule(axum::Json(body)).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["message"], "Mode must be 'manual' or 'smart'");
    }
}
