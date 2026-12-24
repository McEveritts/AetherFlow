use super::quotas::{list_user_quota_records_conn, normalize_quota_record, update_user_quota};
use af_models::api_quotas::{QuotaList, QuotaOperationResponse, UserQuota};
use axum::extract::Path;
use axum::http::StatusCode;
use std::env;

#[tokio::test]
async fn update_user_quota_rejects_overflowing_values_before_journalling_or_runner() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    crate::plugins::tests::ensure_shared_test_db();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO users(id, username, role) VALUES (702, 'quota-overflow-user', 'user')",
            [],
        )
        .unwrap();
    }
    // Point runner socket to a non-existent path so any runner invocation would fail with 502.
    env::set_var(
        "AETHERFLOW_RUNNER_SOCK",
        "/tmp/af-nonexistent-runner-overflow.sock",
    );

    for payload in [
        serde_json::json!({ "quota_bytes": i64::MAX }),
        serde_json::json!({ "quota_bytes": i64::MAX - 1 }),
        serde_json::json!({ "quota_bytes": i64::MAX - 1022 }),
        serde_json::json!({ "quota_bytes": u64::MAX }),
    ] {
        let request = serde_json::from_value(payload.clone()).unwrap();
        let resp = update_user_quota(Path(702), axum::Json(request)).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "overflowing quota payload {payload} must return 400 BAD_REQUEST"
        );
    }

    let rollbacks: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM quota_rollbacks WHERE user_id = 702",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        rollbacks, 0,
        "rejected overflow quota must not journal rollback rows"
    );
}

/// The record as `af-api` declared it before the type moved to `af-models`.
#[derive(serde::Serialize)]
struct OldUserQuotaRecord {
    user_id: i64,
    username: String,
    quota_bytes: i64,
    used_bytes: i64,
    available_bytes: i64,
    usage_pct: f64,
    configured: bool,
    status: String,
    source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    updated_at: String,
    #[serde(rename = "usedGB")]
    used_gb: f64,
    #[serde(rename = "totalGB")]
    total_gb: f64,
    percentage: f64,
}

#[test]
fn quota_bodies_are_the_ones_the_old_code_sent() {
    let gib = 1024_i64.pow(3);
    let record = |quota_bytes, used_bytes, updated_at: &str| {
        normalize_quota_record(UserQuota {
            user_id: 7,
            username: "tenant".into(),
            quota_bytes,
            used_bytes,
            status: " Active ".into(),
            source: "import".into(),
            updated_at: updated_at.into(),
            ..Default::default()
        })
    };
    let old = |quota_bytes, used_bytes, available_bytes, percentage, updated_at: &str| {
        OldUserQuotaRecord {
            user_id: 7,
            username: "tenant".into(),
            quota_bytes,
            used_bytes,
            available_bytes,
            usage_pct: percentage,
            configured: quota_bytes > 0,
            status: "active".into(),
            source: "manual".into(),
            updated_at: updated_at.into(),
            used_gb: used_bytes as f64 / gib as f64,
            total_gb: quota_bytes as f64 / gib as f64,
            percentage,
        }
    };
    let limited = record(4 * gib, gib, "2026-12-01 10:00:00");
    let unlimited = record(0, 5, "");
    let old_limited = old(4 * gib, gib, 3 * gib, 25.0, "2026-12-01 10:00:00");
    let old_unlimited = old(0, 5, 0, 0.0, "");

    // `GET /api/v1/auth/user/quota`, the key order included.
    assert_eq!(
        serde_json::to_string(&limited).unwrap(),
        serde_json::to_string(&old_limited).unwrap()
    );
    // `GET /api/v1/admin/quotas`
    assert_eq!(
        serde_json::to_value(QuotaList {
            quotas: vec![limited.clone(), unlimited]
        })
        .unwrap(),
        serde_json::json!({ "quotas": [&old_limited, &old_unlimited] })
    );
    // `PUT /api/v1/admin/quotas/{id}` and its `/refresh`
    assert_eq!(
        serde_json::to_value(QuotaOperationResponse {
            message: "Storage usage scanned".into(),
            quota: limited,
        })
        .unwrap(),
        serde_json::json!({ "message": "Storage usage scanned", "quota": &old_limited })
    );
}

#[test]
fn quota_rows_from_the_database_reach_the_dashboard_unchanged() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE users(id INTEGER PRIMARY KEY, username TEXT);
         CREATE TABLE user_quotas(user_id INTEGER PRIMARY KEY, quota_bytes INTEGER,
             used_bytes INTEGER, status TEXT, source TEXT, updated_at TEXT);
         INSERT INTO users VALUES(1, 'anna'), (2, 'ben');
         INSERT INTO user_quotas VALUES(2, 200, 50, 'suspended', 'runner', '2026-12-01 10:00:00');",
    )
    .unwrap();
    let sent = QuotaList {
        quotas: list_user_quota_records_conn(&conn).unwrap(),
    };
    let received: QuotaList = serde_json::from_str(&serde_json::to_string(&sent).unwrap()).unwrap();
    assert_eq!(received, sent);
    let ben = &received.quotas[1];
    assert_eq!((ben.quota_bytes, ben.used_bytes), (200, 50));
    assert_eq!(
        (ben.status.as_str(), ben.available_bytes),
        ("suspended", 150)
    );
}
