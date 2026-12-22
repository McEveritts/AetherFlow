use super::approvals::*;
use super::planning::*;
use super::restore::*;
use super::snapshot::*;
use super::types::*;
use super::*;
use rusqlite::Connection;

use std::path::{Path, PathBuf};

const AF_DB_LIB: &str = include_str!("../../../af-db/src/lib.rs");
const MIGRATION_20: &str = include_str!("../../../af-db/src/migrations/020_streaming_history.sql");

struct DisposableDb {
    connection: Connection,
    database_path: PathBuf,
    root: PathBuf,
}

impl Drop for DisposableDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn raw_migration_19_table(migration_start: usize, marker: &str) -> String {
    let migration = &AF_DB_LIB[migration_start..];
    let literal_start = migration.find(marker).expect("migration 19 raw SQL marker") + 3;
    let literal_end = migration[literal_start..]
        .find("\"#")
        .expect("raw SQL terminator");
    migration[literal_start..literal_start + literal_end].to_owned()
}

fn disposable_db() -> DisposableDb {
    let root = std::env::temp_dir().join(format!(
        "aetherflow-streaming-portability-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let database_path = root.join("streaming.sqlite");
    let connection = Connection::open(&database_path).unwrap();
    connection.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    let migration_start = AF_DB_LIB.find("        19,\n        \"Add streaming_servers, streaming_history, and streaming_bandwidth_samples tables\"")
        .expect("migration 19 registration");
    for marker in [
        "r#\"CREATE TABLE IF NOT EXISTS streaming_servers",
        "r#\"CREATE TABLE IF NOT EXISTS streaming_history",
        "r#\"CREATE TABLE IF NOT EXISTS streaming_bandwidth_samples",
    ] {
        connection
            .execute_batch(&raw_migration_19_table(migration_start, marker))
            .unwrap();
    }
    connection.execute_batch(MIGRATION_20).unwrap();
    DisposableDb {
        connection,
        database_path,
        root,
    }
}

fn seed_sensitive_data(connection: &Connection) {
    connection.execute(
        "INSERT INTO streaming_servers(provider,name,url,api_key,enabled,server_id,server_version) VALUES ('jellyfin','Media','http://media.local','provider-secret-should-never-export',1,'server-a','10.9')",
        [],
    ).unwrap();
    connection.execute(
        "INSERT INTO streaming_history(id,session_key,provider,server_name,user_id,user_name,client_name,device_name,device_id,ip_address,item_id,item_name,item_type,series_name,series_id,season_number,episode_number,production_year,play_method,container,video_codec,video_resolution,audio_codec,audio_channels,subtitle_codec,hw_accel,transcode_reasons,bitrate_bps,duration_secs,watched_secs,data_used_bytes,completion_pct,started_at,last_seen_at,ended_at,is_active,provenance,server_id,source_event_id,timestamp_certainty,byte_accuracy,policy_status) VALUES (7,'jellyfin:session-7:item-2','jellyfin','Media','provider-user-2','Sam','TV','Living Room','device-secret-should-never-export','192.0.2.8','item-2','Example','Movie','','',NULL,NULL,NULL,'DirectPlay','','','','',NULL,'','','',NULL,NULL,NULL,NULL,NULL,'2026-10-01T12:00:00Z','2026-10-01T12:30:00Z',NULL,0,'imported_event','server-a','event-7','source_event','unrecorded','included')",
        [],
    ).unwrap();
    connection.execute(
        "INSERT INTO streaming_history_labels(history_id,kind,value,name) VALUES (7,'library','library-3','Films')",
        [],
    ).unwrap();
    connection.execute(
        "INSERT INTO streaming_session_samples(history_id,sampled_at,observed_secs,playing,bitrate_bps) VALUES (7,1790856000,30,1,1200000)",
        [],
    ).unwrap();
    connection.execute(
        "INSERT INTO streaming_bandwidth_samples(id,timestamp,provider,active_streams,direct_play_count,direct_stream_count,transcode_count,total_bitrate_bps,bytes_delta) VALUES (4,NULL,'jellyfin',1,1,0,0,1200000,NULL)",
        [],
    ).unwrap();
    connection.execute(
        "UPDATE streaming_tracking_policies SET minimum_watch_secs=45,excluded_users='[]',excluded_libraries='[]',reconnect_window_secs=30 WHERE id=1",
        [],
    ).unwrap();
}

fn export_archive(connection: &Connection) -> StreamingArchive {
    build_archive(connection, 1_798_876_800).unwrap()
}

fn preview_and_token(
    connection: &Connection,
    archive: &StreamingArchive,
    mode: RestoreMode,
    actor_id: i64,
    now: i64,
) -> (RestorePreview, String) {
    let preview = inspect_restore(connection, archive, mode).unwrap();
    let (token, _) = issue_approval(
        actor_id,
        mode,
        &preview.archive_sha256,
        &preview.preview_sha256,
        now,
    )
    .unwrap();
    (preview, token)
}

fn query_counts(connection: &Connection) -> (i64, i64, i64, i64, i64) {
    connection.query_row(
        "SELECT (SELECT COUNT(*) FROM streaming_history),(SELECT COUNT(*) FROM streaming_history_labels),(SELECT COUNT(*) FROM streaming_session_samples),(SELECT COUNT(*) FROM streaming_bandwidth_samples),(SELECT COUNT(*) FROM streaming_history_audit)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).unwrap()
}

fn assert_private_backup_exists(root: &Path) {
    let backup_dir = std::fs::read_dir(root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("streaming-backup-")
        })
        .expect("verified_backup created a private backup directory");
    let backup = backup_dir.join("before-migration.sqlite");
    assert!(backup.is_file());
    let verification =
        Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        verification
            .query_row::<String, _, _>("PRAGMA quick_check", [], |row| row.get(0))
            .unwrap(),
        "ok"
    );
}

#[test]
fn archive_round_trip_is_secret_free_and_preserves_provenance_and_nulls() {
    let source = disposable_db();
    seed_sensitive_data(&source.connection);
    source
        .connection
        .execute("CREATE TABLE unrelated_sentinel(value TEXT NOT NULL)", [])
        .unwrap();
    source
        .connection
        .execute(
            "INSERT INTO unrelated_sentinel VALUES ('leave-me-alone')",
            [],
        )
        .unwrap();
    let archive = export_archive(&source.connection);
    let encoded = serde_json::to_string(&archive).unwrap();
    assert!(!encoded.contains("provider-secret-should-never-export"));
    assert!(!encoded.contains("device-secret-should-never-export"));
    assert!(!encoded.contains("Living Room"));
    assert!(!encoded.contains("192.0.2.8"));
    assert_eq!(archive.data.history[0].provenance, "imported_event");
    assert_eq!(
        archive.data.history[0].source_event_id.as_deref(),
        Some("event-7")
    );
    assert_eq!(archive.data.history[0].season_number, None);
    assert_eq!(archive.data.bandwidth_samples[0].timestamp, None);
    assert_eq!(archive.data.bandwidth_samples[0].bytes_delta, None);

    let mut target = disposable_db();
    target
        .connection
        .execute("CREATE TABLE unrelated_sentinel(value TEXT NOT NULL)", [])
        .unwrap();
    target
        .connection
        .execute(
            "INSERT INTO unrelated_sentinel VALUES ('leave-me-alone')",
            [],
        )
        .unwrap();
    target.connection.execute(
        "INSERT INTO streaming_servers(provider,name,url,api_key,server_id) VALUES ('jellyfin','Local','http://local','keep-target-secret','target-server')",
        [],
    ).unwrap();
    let (preview, token) = preview_and_token(
        &target.connection,
        &archive,
        RestoreMode::Replace,
        44,
        1_798_876_800,
    );
    let restored = restore_connection(
        &mut target.connection,
        target.database_path.to_str().unwrap(),
        44,
        RestoreMode::Replace,
        &archive,
        &token,
        1_798_876_800,
    )
    .unwrap();
    assert_eq!(restored.archive_counts, archive.data.counts());
    assert_eq!(restored.preview_sha256, preview.preview_sha256);
    assert_eq!(query_counts(&target.connection), (1, 1, 1, 1, 1));
    let device_name: String = target
        .connection
        .query_row(
            "SELECT device_name FROM streaming_history WHERE id=7",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let ip_address: String = target
        .connection
        .query_row(
            "SELECT ip_address FROM streaming_history WHERE id=7",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(device_name.is_empty());
    assert!(ip_address.is_empty());
    let sentinel: String = target
        .connection
        .query_row("SELECT value FROM unrelated_sentinel", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sentinel, "leave-me-alone");
    let api_key: String = target
        .connection
        .query_row(
            "SELECT api_key FROM streaming_servers WHERE provider='jellyfin'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(api_key, "keep-target-secret");
    assert_private_backup_exists(&target.root);
    if let Ok(path) = std::env::var("AF_STREAMING_PORTABILITY_FIXTURE") {
        let preview = response_from_preview(&preview, token, 1_798_876_800 + APPROVAL_TTL_SECS);
        let fixture =
            serde_json::json!({ "archive": archive, "preview": preview, "restored": restored });
        std::fs::write(path, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();
    }
}

#[test]
fn approval_is_actor_bound_expiring_one_time_and_preview_is_revalidated() {
    let source = disposable_db();
    seed_sensitive_data(&source.connection);
    let archive = export_archive(&source.connection);
    let mut target = disposable_db();
    let (_, wrong_actor_token) =
        preview_and_token(&target.connection, &archive, RestoreMode::Merge, 44, 1000);
    assert!(consume_approval(
        &wrong_actor_token,
        45,
        RestoreMode::Merge,
        &archive.manifest.sha256,
        1001
    )
    .is_err());

    let (_, expired_token) =
        preview_and_token(&target.connection, &archive, RestoreMode::Merge, 44, 1000);
    assert!(consume_approval(
        &expired_token,
        44,
        RestoreMode::Merge,
        &archive.manifest.sha256,
        1301
    )
    .is_err());

    let (preview, stale_token) =
        preview_and_token(&target.connection, &archive, RestoreMode::Replace, 44, 2000);
    target
        .connection
        .execute(
            "INSERT INTO streaming_bandwidth_samples(id,provider) VALUES (123,'jellyfin')",
            [],
        )
        .unwrap();
    let stale = restore_connection(
        &mut target.connection,
        target.database_path.to_str().unwrap(),
        44,
        RestoreMode::Replace,
        &archive,
        &stale_token,
        2001,
    );
    assert!(stale.is_err());
    assert_eq!(query_counts(&target.connection).3, 1);
    assert_eq!(query_counts(&target.connection).4, 0);
    assert!(!preview.preview_sha256.is_empty());
}

#[test]
fn audit_failure_rolls_back_restore_and_preserves_unrelated_data() {
    let source = disposable_db();
    seed_sensitive_data(&source.connection);
    let archive = export_archive(&source.connection);
    let mut target = disposable_db();
    target
        .connection
        .execute("CREATE TABLE unrelated_sentinel(value TEXT NOT NULL)", [])
        .unwrap();
    target
        .connection
        .execute("INSERT INTO unrelated_sentinel VALUES ('stable')", [])
        .unwrap();
    target.connection.execute_batch(
        "CREATE TRIGGER reject_portability_audit BEFORE INSERT ON streaming_history_audit BEGIN SELECT RAISE(ABORT,'audit unavailable'); END;",
    ).unwrap();
    let (_, token) =
        preview_and_token(&target.connection, &archive, RestoreMode::Replace, 44, 3000);
    let result = restore_connection(
        &mut target.connection,
        target.database_path.to_str().unwrap(),
        44,
        RestoreMode::Replace,
        &archive,
        &token,
        3001,
    );
    assert!(result.is_err());
    assert_eq!(query_counts(&target.connection), (0, 0, 0, 0, 0));
    let sentinel: String = target
        .connection
        .query_row("SELECT value FROM unrelated_sentinel", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sentinel, "stable");
}

#[test]
fn rejects_unknown_fields_bad_hash_duplicate_event_identity_and_size() {
    let source = disposable_db();
    seed_sensitive_data(&source.connection);
    let archive = export_archive(&source.connection);
    let mut tampered = archive.clone();
    tampered.data.history[0].item_name = "tampered".to_owned();
    assert!(tampered.validate().is_err());
    let mut duplicate = archive.clone();
    let mut duplicate_row = duplicate.data.history[0].clone();
    duplicate_row.id = 8;
    duplicate_row.session_key = "different-session".to_owned();
    duplicate.data.history.push(duplicate_row);
    duplicate.manifest.record_counts.history = 2;
    duplicate.manifest.sha256 = duplicate.digest().unwrap();
    assert!(duplicate.validate().is_err());
    assert!(validate_archive_bytes(&vec![b' '; MAX_BODY_BYTES + 1]).is_err());
    let encoded = serde_json::to_vec(&archive).unwrap();
    let mut with_unknown = serde_json::from_slice::<serde_json::Value>(&encoded).unwrap();
    with_unknown["data"]["history"][0]["ipAddress"] =
        serde_json::Value::String("private".to_owned());
    let bytes = serde_json::to_vec(&with_unknown).unwrap();
    assert!(validate_archive_bytes(&bytes).is_err());
}
