use crate::crypto::{encrypt_with_key, AES_MASTER_KEY};
use crate::pool::{build_read_pool, migrate, prune_expired_data_with_connection};
use crate::*;
use chrono::Utc;
use once_cell::sync::Lazy;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, Connection};
use std::env;
use std::fs;
use std::sync::Mutex;
use std::time::Duration;

pub(crate) static TEST_DB_MUTEX: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[test]
fn revocation_query_distinguishes_absent_revoked_and_database_errors() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let conn = Connection::open_in_memory().unwrap();
    assert!(token_revocation_status_with_conn(&conn, "session").is_err());
    conn.execute_batch(
        "CREATE TABLE revoked_tokens (jti TEXT PRIMARY KEY, expires_at TEXT NOT NULL);",
    )
    .unwrap();
    assert!(!token_revocation_status_with_conn(&conn, "absent").unwrap());
    for (jti, expiry) in [
        (
            "active",
            (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
        ),
        (
            "expired",
            (Utc::now() - chrono::Duration::hours(1)).to_rfc3339(),
        ),
        ("bad-date", "invalid".into()),
    ] {
        conn.execute(
            "INSERT INTO revoked_tokens VALUES (?1, ?2)",
            params![jti, expiry],
        )
        .unwrap();
    }
    assert!(token_revocation_status_with_conn(&conn, "active").unwrap());
    assert!(!token_revocation_status_with_conn(&conn, "expired").unwrap());
    assert!(token_revocation_status_with_conn(&conn, "bad-date").is_err());
    conn.execute_batch("DROP TABLE revoked_tokens;").unwrap();
    assert!(token_revocation_status_with_conn(&conn, "absent").is_err());
}

#[test]
fn bounded_read_pool_works_while_writer_is_held_and_cannot_write() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::temp_dir().join(format!(
        "af-read-pool-{}-{}.sqlite",
        std::process::id(),
        rand::random::<u64>()
    ));
    let writer_pool = Pool::builder()
        .max_size(1)
        .build(SqliteConnectionManager::file(&path))
        .unwrap();
    let writer = writer_pool.get().unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE example (id INTEGER); INSERT INTO example VALUES (1); BEGIN IMMEDIATE; INSERT INTO example VALUES (2);").unwrap();
    let readers = build_read_pool(path.to_str().unwrap()).unwrap();
    let reader = readers.get().unwrap();
    let count: i64 = reader
        .query_row("SELECT COUNT(*) FROM example", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        count, 1,
        "Reader sees committed WAL snapshot while writer is busy"
    );
    assert!(reader
        .execute("INSERT INTO example VALUES (3)", [])
        .is_err());
    assert_eq!(readers.max_size(), 8);
    writer.execute_batch("ROLLBACK;").unwrap();
    drop(reader);
    drop(readers);
    drop(writer);
    drop(writer_pool);
    let _ = fs::remove_file(path);
}

#[test]
fn test_decrypt_key_requires_master_key_for_ciphertext() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let encrypted = encrypt_with_key("fixture-secret", &[1; 32]).unwrap();
    let previous = AES_MASTER_KEY
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let encrypted_result = decrypt_key(&encrypted);
    let plaintext_result = decrypt_key("local-development-key");
    *AES_MASTER_KEY.write().unwrap_or_else(|e| e.into_inner()) = previous;

    let error = encrypted_result.unwrap_err().to_string();
    assert!(error.contains("AES_MASTER_KEY is required"));
    assert!(!error.contains(&encrypted));
    assert_eq!(plaintext_result.unwrap(), "local-development-key");
}

#[test]
fn test_round3_64hex_aes_key_schema24_and_revoked_lineage_epoch_mfa() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let hex_key: String = (0u8..32).map(|b| format!("{b:02x}")).collect();
    let parsed = parse_aes_key_bytes(&hex_key).expect("64-char hex AES key must decode");
    assert_eq!(parsed[0], 0x00);
    assert_eq!(parsed[1], 0x01);
    assert!(parse_aes_key_bytes(&hex_key[..16]).is_err());
    assert!(parse_aes_key_bytes(&"z".repeat(64)).is_err());

    env::set_var("AES_MASTER_KEY", &hex_key);
    init_aes_key().unwrap();
    let ct = encrypt_key("hex-key-secret-value").unwrap();
    assert!(ct.starts_with("enc:v1:"));
    assert_eq!(decrypt_key(&ct).unwrap(), "hex-key-secret-value");

    env::set_var("DB_PATH", ":memory:");
    init_db().unwrap();
    let conn = get_conn().unwrap();
    let max_ver: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(max_ver, 32, "MAX(schema_versions.version) must be 32");

    conn.execute(
        "INSERT INTO users (id, username, role) VALUES (777, 'r3_db_user', 'user')",
        [],
    )
    .unwrap();

    revoke_token_in_tx(&conn, "r3-jti-1", Duration::from_secs(600)).unwrap();
    record_revoked_token_lineage_in_tx(&conn, "r3-jti-1", "r3-family-99", 777).unwrap();
    assert_eq!(
        resolve_revoked_token_family_in_tx(&conn, "r3-jti-1", 777)
            .unwrap()
            .as_deref(),
        Some("r3-family-99")
    );

    store_mfa_challenge_in_tx(&conn, "r3-mfa-tok", 777, 10, Duration::from_secs(300)).unwrap();
    let (_, ver) = begin_mfa_attempt_with_epoch(&conn, "r3-mfa-tok")
        .unwrap()
        .expect("challenge must exist");
    assert_eq!(ver, 10);
    assert!(!consume_mfa_challenge_with_epoch(&conn, "r3-mfa-tok", 777, 11).unwrap());
    assert!(consume_mfa_challenge_with_epoch(&conn, "r3-mfa-tok", 777, 10).unwrap());
}

#[test]
fn test_round7_migrate_legacy_secrets_encrypts_settings_totp_and_streaming() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    env::set_var("AES_MASTER_KEY", "c".repeat(64));
    init_aes_key().unwrap();
    env::set_var("DB_PATH", ":memory:");
    init_db().unwrap();

    {
        let conn = get_conn().unwrap();
        conn.execute(
            "UPDATE settings SET gemini_api_key = 'plain-gemini', openai_api_key = 'plain-openai', anthropic_api_key = 'plain-anthropic' WHERE id = 1",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO users (id, username, role, totp_secret, totp_enabled) VALUES (888, 'r7_mfa_user', 'admin', 'JBSWY3DPEHPK3PXP', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO streaming_servers (provider, name, url, api_key, enabled) VALUES ('jellyfin', 'JF', 'http://127.0.0.1:8096', 'plain-jf-api-key', 1)",
            [],
        )
        .unwrap();
    }

    migrate_legacy_secrets().expect("migrate_legacy_secrets must succeed");

    let conn = get_conn().unwrap();
    let (gem, oai, ant): (String, String, String) = conn
        .query_row(
            "SELECT gemini_api_key, openai_api_key, anthropic_api_key FROM settings WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(gem.starts_with("enc:v1:"));
    assert!(oai.starts_with("enc:v1:"));
    assert!(ant.starts_with("enc:v1:"));
    assert_eq!(decrypt_key(&gem).unwrap(), "plain-gemini");
    assert_eq!(decrypt_key(&oai).unwrap(), "plain-openai");
    assert_eq!(decrypt_key(&ant).unwrap(), "plain-anthropic");

    let totp_enc: String = conn
        .query_row("SELECT totp_secret FROM users WHERE id = 888", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(totp_enc.starts_with("enc:v1:"));
    assert_eq!(decrypt_key(&totp_enc).unwrap(), "JBSWY3DPEHPK3PXP");

    let stream_enc: String = conn
        .query_row(
            "SELECT api_key FROM streaming_servers WHERE provider = 'jellyfin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(stream_enc.starts_with("enc:v1:"));
    assert_eq!(decrypt_key(&stream_enc).unwrap(), "plain-jf-api-key");
}

#[test]
fn test_init_aes_key_requires_key_when_aetherflow_env_production() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let prev_aes = env::var("AES_MASTER_KEY").ok();
    let prev_af_env = env::var("AETHERFLOW_ENV").ok();
    let prev_gin = env::var("GIN_MODE").ok();
    let prev_skip = env::var("AETHERFLOW_SKIP_ENV_FILES").ok();

    env::remove_var("AES_MASTER_KEY");
    env::remove_var("GIN_MODE");
    env::set_var("AETHERFLOW_SKIP_ENV_FILES", "1");
    env::set_var("AETHERFLOW_ENV", "production");

    let err = init_aes_key()
        .expect_err("AETHERFLOW_ENV=production without AES_MASTER_KEY must fail closed");
    assert!(err
        .to_string()
        .contains("AES_MASTER_KEY is required in production"));
    assert!(!err.to_string().contains("GIN_MODE"));

    env::set_var("AETHERFLOW_ENV", "disposable-guest-lifecycle-drill");
    env::set_var("GIN_MODE", "release");
    init_aes_key()
        .expect("legacy GIN_MODE=release must be ignored when AETHERFLOW_ENV is non-production");

    match prev_aes {
        Some(v) => env::set_var("AES_MASTER_KEY", v),
        None => env::remove_var("AES_MASTER_KEY"),
    }
    match prev_af_env {
        Some(v) => env::set_var("AETHERFLOW_ENV", v),
        None => env::remove_var("AETHERFLOW_ENV"),
    }
    match prev_gin {
        Some(v) => env::set_var("GIN_MODE", v),
        None => env::remove_var("GIN_MODE"),
    }
    match prev_skip {
        Some(v) => env::set_var("AETHERFLOW_SKIP_ENV_FILES", v),
        None => env::remove_var("AETHERFLOW_SKIP_ENV_FILES"),
    }
}

#[test]
fn test_migrate_is_atomic_on_mid_migration_failure() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_versions (
            version INTEGER PRIMARY KEY,
            description TEXT NOT NULL,
            applied_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );",
    )
    .unwrap();

    let err = migrate(
        &conn,
        99,
        "failing partial migration",
        &[
            "CREATE TABLE atomic_test_table (id INTEGER PRIMARY KEY);",
            "THIS IS NOT VALID SQL;",
        ],
    )
    .expect_err("invalid second statement must fail migration");
    assert!(!err.to_string().is_empty());
    assert!(
        conn.is_autocommit(),
        "connection must not stay in transaction"
    );

    let table_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='atomic_test_table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        table_exists, 0,
        "first DDL statement must be rolled back when later statement fails"
    );
    let version_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_versions WHERE version = 99",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version_exists, 0);

    // Now apply a valid migration and verify idempotent re-run
    migrate(
        &conn,
        99,
        "valid atomic migration",
        &["CREATE TABLE atomic_test_table (id INTEGER PRIMARY KEY);"],
    )
    .unwrap();
    migrate(
        &conn,
        99,
        "valid atomic migration",
        &["THIS WOULD FAIL IF RE-EXECUTED;"],
    )
    .unwrap();
    let version_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_versions WHERE version = 99",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version_count, 1);
}

#[test]
fn test_per_user_broadcast_notification_reads_isolate_users() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    env::set_var("DB_PATH", ":memory:");
    init_db().unwrap();
    let conn = get_conn().unwrap();

    // Seed two broadcast notifications (user_id IS NULL) and one owned per user
    conn.execute(
        "INSERT INTO notifications (id, user_id, level, title, message, read)
         VALUES (1, NULL, 'info', 'Broadcast A', 'Hello all', 0),
                (2, NULL, 'warning', 'Broadcast B', 'Maintenance', 0),
                (3, 1, 'info', 'User 1 private', 'Only 1', 0),
                (4, 2, 'error', 'User 2 private', 'Only 2', 0)",
        [],
    )
    .unwrap();

    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 1).unwrap(),
        3
    );
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 2).unwrap(),
        3
    );

    // User 1 cannot mark User 2's private notification read
    assert!(!mark_notification_read_for_user_with_conn(&conn, 1, 4).unwrap());
    assert!(!mark_notification_read_for_user_with_conn(&conn, 1, 999).unwrap());

    // User 1 marks Broadcast A (id=1) read: notifications.read MUST stay 0!
    assert!(mark_notification_read_for_user_with_conn(&conn, 1, 1).unwrap());
    let broadcast_global_read: bool = conn
        .query_row("SELECT read FROM notifications WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        !broadcast_global_read,
        "marking broadcast notification read for user 1 must NOT mutate notifications.read"
    );

    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 1).unwrap(),
        2
    );
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 2).unwrap(),
        3
    );

    let (u1_list, u1_unread) = list_notifications_for_user_with_conn(&conn, 1, 50, 0).unwrap();
    assert_eq!(u1_unread, 2);
    assert_eq!(u1_list.len(), 3);
    let u1_b1 = u1_list.iter().find(|n| n.id == 1).unwrap();
    assert!(u1_b1.read);

    let (u2_list, u2_unread) = list_notifications_for_user_with_conn(&conn, 2, 50, 0).unwrap();
    assert_eq!(u2_unread, 3);
    let u2_b1 = u2_list.iter().find(|n| n.id == 1).unwrap();
    assert!(!u2_b1.read, "Broadcast A must remain unread for user 2");

    // User 1 dismisses all remaining unread (Broadcast B id=2 + private id=3)
    let dismissed_u1 = dismiss_all_notifications_for_user_with_conn(&conn, 1).unwrap();
    assert_eq!(dismissed_u1, 2);
    assert_eq!(
        dismiss_all_notifications_for_user_with_conn(&conn, 1).unwrap(),
        0
    );
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 1).unwrap(),
        0
    );

    // User 2 still has all 3 unread (both broadcasts + User 2 private)!
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 2).unwrap(),
        3
    );
    let dismissed_u2 = dismiss_all_notifications_for_user_with_conn(&conn, 2).unwrap();
    assert_eq!(dismissed_u2, 3);
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 2).unwrap(),
        0
    );
}

#[test]
fn pruning_runs_on_the_real_schema_and_removes_old_notifications() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    env::set_var("DB_PATH", ":memory:");
    init_db().unwrap();
    let conn = get_conn().unwrap();
    conn.execute_batch(
        "DELETE FROM users;
         INSERT INTO users (id, username, role, account_type) VALUES
            (1, 'ada', 'admin', 'human'), (2, 'bo', 'user', 'human'),
            (3, 'peer-1', 'user', 'peer');
         INSERT INTO notifications (id, user_id, title, message, read, created_at) VALUES
            (1, 1, 'own, read, 29 days', '', 1, datetime('now', '-29 days')),
            (2, 1, 'own, read, 31 days', '', 1, datetime('now', '-31 days')),
            (3, 1, 'own, unread, 89 days', '', 0, datetime('now', '-89 days')),
            (4, 1, 'own, unread, 91 days', '', 0, datetime('now', '-91 days')),
            (5, NULL, 'all, read by everyone, 29 days', '', 0, datetime('now', '-29 days')),
            (6, NULL, 'all, read by everyone, 31 days', '', 0, datetime('now', '-31 days')),
            (7, NULL, 'all, read by one, 89 days', '', 0, datetime('now', '-89 days')),
            (8, NULL, 'all, read by one, 91 days', '', 0, datetime('now', '-91 days')),
            (9, 1, 'not delivered yet', '', 1, datetime('now', '-91 days')),
            (10, 1, 'delivered', '', 1, datetime('now', '-31 days')),
            (11, 1, 'RFC 3339 date', '', 1, '2001-01-01T00:00:00Z');
         INSERT INTO notification_reads (notification_id, user_id) VALUES
            (5, 1), (5, 2), (6, 1), (6, 2), (7, 1), (8, 1);
         INSERT INTO notification_delivery_log (channel_id, channel_type, notification_id, status)
            VALUES (1, 'webhook', 9, 'pending'), (1, 'webhook', 10, 'delivered');",
    )
    .unwrap();

    let failures = prune_expired_data_with_connection(&conn);
    assert!(failures.is_empty(), "{failures:?}");

    let ids = |sql: &str| -> Vec<i64> {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(
        ids("SELECT id FROM notifications ORDER BY id"),
        [1, 3, 5, 7, 9]
    );
    assert_eq!(
        ids("SELECT DISTINCT notification_id FROM notification_reads ORDER BY 1"),
        [5, 7]
    );
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 1).unwrap(),
        1
    );
    assert_eq!(
        count_unread_notifications_for_user_with_conn(&conn, 2).unwrap(),
        1
    );
}

struct TestDbPathGuard(Option<std::ffi::OsString>);

impl Drop for TestDbPathGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => env::set_var("DB_PATH", value),
            None => env::remove_var("DB_PATH"),
        }
    }
}

fn table_columns(conn: &Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare PRAGMA table_info");
    stmt.query_map([], |row| row.get::<_, String>(1))
        .expect("query PRAGMA table_info")
        .map(|row| row.expect("read column name"))
        .collect()
}

struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sqlite_object_exists(conn: &Connection, obj_type: &str, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = ?1 AND name = ?2)",
        params![obj_type, name],
        |r| r.get(0),
    )
    .expect("query sqlite_master")
}

fn assert_no_legacy_cluster_objects(conn: &Connection) {
    for table in [
        "cluster_nodes",
        "cluster_enrollment_tokens",
        "cluster_commands",
    ] {
        assert!(
            !sqlite_object_exists(conn, "table", table),
            "legacy table {table} must not exist after migration 26"
        );
    }
    for index in [
        "idx_cluster_nodes_status",
        "idx_cluster_commands_node_status",
    ] {
        assert!(
            !sqlite_object_exists(conn, "index", index),
            "legacy index {index} must not exist after migration 26"
        );
    }
}

fn assert_db_integrity(conn: &Connection) {
    let mut fk_stmt = conn
        .prepare("PRAGMA foreign_key_check")
        .expect("prepare PRAGMA foreign_key_check");
    let fk_violations: Vec<String> = fk_stmt
        .query_map([], |row| row.get::<_, String>(0))
        .expect("run PRAGMA foreign_key_check")
        .map(|row| row.expect("read foreign_key_check row"))
        .collect();
    assert!(
        fk_violations.is_empty(),
        "database must have zero foreign key violations, found: {fk_violations:?}"
    );

    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("run PRAGMA integrity_check");
    assert_eq!(integrity, "ok", "PRAGMA integrity_check must return ok");
}

fn expected_peer_table_columns() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        (
            "peer_identity",
            &["id", "wg_pubkey", "tunnel_ip", "wg_port", "created_at"],
        ),
        (
            "peer_links",
            &[
                "id",
                "name",
                "wg_pubkey",
                "tunnel_ip",
                "endpoint",
                "wg_port",
                "state",
                "peer_version",
                "peer_protocol",
                "capabilities",
                "rtt_ms",
                "last_ok_at",
                "last_error",
                "consecutive_failures",
                "inbound_token_hash",
                "pending_attempt_id",
                "pending_expires_at",
                "created_at",
                "updated_at",
            ],
        ),
        (
            "peer_grants",
            &[
                "id",
                "link_id",
                "run_as_user_id",
                "access",
                "token_hash",
                "created_by",
                "created_at",
                "revoked_at",
            ],
        ),
        (
            "peer_received_grants",
            &[
                "link_id",
                "grant_id",
                "run_as_user_id",
                "access",
                "created_by",
                "created_at",
                "generation",
                "revoked_at",
                "credential_id",
                "updated_at",
            ],
        ),
        (
            "peer_received_grant_cleanups",
            &["link_id", "credential_id", "generation", "updated_at"],
        ),
        (
            "peer_grant_epochs",
            &["link_id", "issuer_generation", "active_op_id", "updated_at"],
        ),
        (
            "peer_pairing_windows",
            &["id", "code_hash", "expires_at", "consumed_at"],
        ),
        (
            "peer_pairing_attempts",
            &[
                "id",
                "window_id",
                "remote_name",
                "remote_pubkey",
                "remote_tunnel_ip",
                "remote_endpoint",
                "source_ip",
                "status",
                "error_code",
                "expires_at",
                "created_at",
            ],
        ),
        (
            "peer_exports",
            &[
                "id",
                "link_id",
                "path",
                "writable",
                "squash_uid",
                "squash_gid",
                "created_at",
            ],
        ),
        (
            "peer_mounts",
            &[
                "id",
                "link_id",
                "remote_path",
                "mount_path",
                "unit_name",
                "writable",
                "purpose",
                "state",
                "last_error",
            ],
        ),
        (
            "transcode_workers",
            &[
                "link_id",
                "enabled",
                "weight",
                "max_jobs",
                "ffmpeg_version",
                "encoders",
                "render_node",
                "parity_ok",
                "parity_error",
            ],
        ),
        (
            "transcode_jobs",
            &[
                "id",
                "link_id",
                "started_at",
                "ended_at",
                "exit_code",
                "request_id",
                "ran_locally",
                "source_app",
            ],
        ),
        (
            "transcode_dispatch_settings",
            &[
                "id",
                "dispatch_policy",
                "local_max_jobs",
                "updated_at",
                "local_max_cpu_jobs",
            ],
        ),
    ]
}

#[test]
fn migration_v26_fresh_db_creates_peer_tables_and_omits_legacy_cluster_tables() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _db_path_guard = TestDbPathGuard(env::var_os("DB_PATH"));

    let dir = TempDirGuard(env::temp_dir().join(format!(
        "af-peer-v26-fresh-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    )));
    fs::create_dir_all(&dir.0).unwrap();
    let db_file = dir.0.join("fresh.sqlite");
    env::set_var("DB_PATH", &db_file);

    init_db().expect("fresh init_db must apply migrations through 32");

    {
        let conn = get_conn().unwrap();
        let max_ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(max_ver, 32);

        let version_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_versions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version_count, 32, "versions 1..=32 must all be recorded");

        let v25_desc: String = conn
            .query_row(
                "SELECT description FROM schema_versions WHERE version = 25",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v25_desc, "Peer clustering");

        let v26_desc: String = conn
            .query_row(
                "SELECT description FROM schema_versions WHERE version = 26",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v26_desc, "Remove legacy master/worker clustering");

        let v27_desc: String = conn
            .query_row(
                "SELECT description FROM schema_versions WHERE version = 27",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v27_desc, "Peer grant direction metadata");

        let v28_desc: String = conn
            .query_row(
                "SELECT description FROM schema_versions WHERE version = 28",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            v28_desc,
            "Add distributed transcode dispatch policy settings"
        );

        for expected_ver in [5, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32] {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM schema_versions WHERE version = ?1",
                    params![expected_ver],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                count, 1,
                "schema_versions must record version {expected_ver} exactly once"
            );
        }

        // Legacy master/worker tables and indexes must never be created on a fresh DB
        assert_no_legacy_cluster_objects(&conn);

        // Unrelated app, auth, and streaming tables remain intact
        for preserved_table in [
            "settings",
            "users",
            "active_sessions",
            "mfa_challenges",
            "revoked_tokens",
            "recovery_codes",
            "oidc_clients",
            "oidc_consents",
            "plugins_registry",
            "streaming_servers",
            "streaming_history",
            "streaming_history_read_revision",
            "mediaflow_queue",
            "app_ingress_configs",
            "pending_actions",
            "admin_audit_log",
            "notifications",
            "notification_reads",
        ] {
            assert!(
                sqlite_object_exists(&conn, "table", preserved_table),
                "table {preserved_table} must exist on fresh v26 DB"
            );
        }

        // Verify exact column layout for all peer clustering & distributed transcode tables
        for (table, expected_cols) in expected_peer_table_columns() {
            let actual = table_columns(&conn, table);
            let expected: Vec<String> = expected_cols.iter().map(|c| (*c).to_string()).collect();
            assert_eq!(actual, expected, "column layout mismatch on table {table}");
        }

        // Verify users.account_type defaults to 'human'
        conn.execute(
            "INSERT INTO users (username, role) VALUES ('fresh-human', 'admin')",
            [],
        )
        .unwrap();
        let account_type: String = conn
            .query_row(
                "SELECT account_type FROM users WHERE username = 'fresh-human'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(account_type, "human");
        assert_db_integrity(&conn);
    }

    // Repeated init_db() must be idempotent and never recreate legacy cluster tables/indexes
    for _ in 0..2 {
        init_db().expect("repeated fresh init_db must succeed");
        let conn = get_conn().unwrap();
        let max_ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(max_ver, 32);
        assert_no_legacy_cluster_objects(&conn);
        let account_type: String = conn
            .query_row(
                "SELECT account_type FROM users WHERE username = 'fresh-human'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(account_type, "human");
        assert_db_integrity(&conn);
    }
}

#[test]
fn migration_v31_adds_google_oauth_config_table_and_encrypts_secret() {
    let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _db_path_guard = TestDbPathGuard(env::var_os("DB_PATH"));

    let dir = TempDirGuard(env::temp_dir().join(format!(
        "af-google-oauth-v30-to-v31-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    )));
    fs::create_dir_all(&dir.0).unwrap();
    env::set_var("DB_PATH", dir.0.join("v30_fixture.sqlite"));
    env::set_var("AES_MASTER_KEY", "a".repeat(64));
    init_aes_key().unwrap();

    init_db().unwrap();
    {
        let conn = get_conn().unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS google_oauth_config;
             DELETE FROM schema_versions WHERE version IN (31, 32);",
        )
        .unwrap();
        assert!(!sqlite_object_exists(&conn, "table", "google_oauth_config"));
    }

    init_db().expect("v30 -> v31+ upgrade must succeed");
    {
        let conn = get_conn().unwrap();
        assert!(sqlite_object_exists(&conn, "table", "google_oauth_config"));
        let max_ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(max_ver, 32);
        assert_eq!(
            load_google_oauth_config_in_conn(&conn).unwrap(),
            StoredGoogleOAuth::Unconfigured
        );

        let err = save_google_oauth_config_in_tx(
            &conn,
            "client-1.apps.googleusercontent.com",
            None,
            "https://panel.example/api/v1/public/auth/google/callback",
            "",
            "",
        )
        .unwrap_err();
        assert!(matches!(err, SaveGoogleOAuthError::SecretRequired));

        let replaced = save_google_oauth_config_in_tx(
            &conn,
            "client-1.apps.googleusercontent.com",
            Some("super-secret-oauth-value"),
            "https://panel.example/api/v1/public/auth/google/callback",
            "alice@example.com",
            "example.org",
        )
        .unwrap();
        assert!(replaced);

        let raw_secret: String = conn
            .query_row(
                "SELECT client_secret FROM google_oauth_config WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(raw_secret.starts_with("enc:v1:"));
        assert!(!raw_secret.contains("super-secret-oauth-value"));

        let loaded = load_google_oauth_config_in_conn(&conn).unwrap();
        let StoredGoogleOAuth::Configured(cfg) = loaded else {
            panic!("expected Configured Google OAuth row, got {loaded:?}");
        };
        assert_eq!(cfg.client_id, "client-1.apps.googleusercontent.com");
        assert_eq!(
            cfg.client_secret.expose_secret(),
            "super-secret-oauth-value"
        );
        assert!(!format!("{cfg:?}").contains("super-secret-oauth-value"));
        assert!(format!("{cfg:?}").contains("[REDACTED]"));

        // Keeping existing secret when new_client_secret is None works and preserves secret.
        let kept = save_google_oauth_config_in_tx(
            &conn,
            "client-2.apps.googleusercontent.com",
            None,
            "https://panel2.example/api/v1/public/auth/google/callback",
            "bob@example.com",
            "",
        )
        .unwrap();
        assert!(!kept);
        let StoredGoogleOAuth::Configured(updated) =
            load_google_oauth_config_in_conn(&conn).unwrap()
        else {
            panic!("expected updated Configured row");
        };
        assert_eq!(updated.client_id, "client-2.apps.googleusercontent.com");
        assert_eq!(
            updated.client_secret.expose_secret(),
            "super-secret-oauth-value"
        );
        assert_eq!(updated.allowed_emails, "bob@example.com");
        assert_eq!(updated.allowed_domains, "");

        // Legacy plaintext rows in google_oauth_config are encrypted by migrate_legacy_secrets.
        conn.execute(
            "UPDATE google_oauth_config SET client_secret = 'legacy-plain-google-secret' WHERE id = 1",
            [],
        )
        .unwrap();
    }
    migrate_legacy_secrets().unwrap();
    {
        let conn = get_conn().unwrap();
        let raw_secret: String = conn
            .query_row(
                "SELECT client_secret FROM google_oauth_config WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(raw_secret.starts_with("enc:v1:"));
        let StoredGoogleOAuth::Configured(migrated) =
            load_google_oauth_config_in_conn(&conn).unwrap()
        else {
            panic!("expected migrated Configured row");
        };
        assert_eq!(
            migrated.client_secret.expose_secret(),
            "legacy-plain-google-secret"
        );

        assert!(clear_google_oauth_config_in_tx(&conn).unwrap());
        assert!(!clear_google_oauth_config_in_tx(&conn).unwrap());
        assert_eq!(
            load_google_oauth_config_in_conn(&conn).unwrap(),
            StoredGoogleOAuth::Unconfigured
        );
        assert_db_integrity(&conn);
    }
}
