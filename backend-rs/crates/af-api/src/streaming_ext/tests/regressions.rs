#![allow(clippy::await_holding_lock)]

use super::{init_isolated_streaming_db, TEST_STREAMING_DB_LOCK};
use crate::streaming_ext::monitor::record_live_sessions_snapshot_for_source_inner;
use af_services::ActiveStreamSession;

#[test]
fn test_live_snapshot_rolls_back_atomically_when_sqlite_write_fails() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("reg_snapshot_atomic_rollback");

    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "CREATE TRIGGER fail_bw_insert BEFORE INSERT ON streaming_bandwidth_samples BEGIN SELECT RAISE(ABORT, 'simulated_bw_write_failure'); END;",
            [],
        )
        .unwrap();
    }

    let session = ActiveStreamSession {
        session_id: "atomic-sess-1".to_string(),
        item_id: "atomic-item-1".to_string(),
        item_name: "Atomic Test".to_string(),
        state: "playing".to_string(),
        bitrate_bps: 8_000_000,
        ..Default::default()
    };

    let err = record_live_sessions_snapshot_for_source_inner(
        "jellyfin",
        std::slice::from_ref(&session),
        15,
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("simulated_bw_write_failure"));

    let conn = af_db::get_conn().unwrap();
    let history_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM streaming_history", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        history_rows, 0,
        "streaming_history insert must roll back when bandwidth sample insert fails"
    );

    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}
