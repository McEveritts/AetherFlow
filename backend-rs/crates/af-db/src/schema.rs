use rusqlite::{params, Connection, OptionalExtension};

use crate::pool::run_atomic_migration_tx;

pub(crate) fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    column_ddl: &str,
) -> anyhow::Result<()> {
    let pragma = format!("PRAGMA table_info({})", table);
    let mut stmt = conn.prepare(&pragma)?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name.eq_ignore_ascii_case(column));
    if !exists {
        let alter = format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, column_ddl);
        conn.execute(&alter, [])?;
    }
    Ok(())
}

pub(crate) fn ensure_security_schema_invariants(conn: &Connection) -> anyhow::Result<()> {
    ensure_column(
        conn,
        "users",
        "sessions_revoked_after",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "active_sessions",
        "family_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        conn,
        "oidc_refresh_tokens",
        "family_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        conn,
        "mfa_challenges",
        "credential_ver",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "revoked_tokens",
        "family_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        conn,
        "revoked_tokens",
        "user_id",
        "INTEGER NOT NULL DEFAULT 0",
    )?;

    let existing_index_sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'idx_oidc_device_codes_user_code'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let needs_unique_index = match existing_index_sql {
        Some(sql) => !sql.to_ascii_uppercase().contains("UNIQUE"),
        None => true,
    };
    if needs_unique_index {
        conn.execute_batch(
            "DELETE FROM oidc_device_codes
             WHERE rowid NOT IN (
                 SELECT MAX(rowid) FROM oidc_device_codes GROUP BY user_code
             );
             DROP INDEX IF EXISTS idx_oidc_device_codes_user_code;
             CREATE UNIQUE INDEX IF NOT EXISTS idx_oidc_device_codes_user_code ON oidc_device_codes(user_code);",
        )?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_active_sessions_family ON active_sessions(family_id)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_mediaflow_file_path ON mediaflow_queue(file_path)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_oidc_refresh_family ON oidc_refresh_tokens(family_id)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_revoked_tokens_family ON revoked_tokens(family_id)",
        [],
    )?;
    Ok(())
}

pub fn ensure_notification_schema_invariants(conn: &Connection) -> anyhow::Result<()> {
    run_atomic_migration_tx(conn, |tx_conn| {
        tx_conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS notification_reads (
                notification_id INTEGER NOT NULL,
                user_id INTEGER NOT NULL,
                read_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (notification_id, user_id)
            );
            CREATE INDEX IF NOT EXISTS idx_notification_reads_user_notification
                ON notification_reads(user_id, notification_id);",
        )?;

        let has_table = |name: &str| -> rusqlite::Result<bool> {
            tx_conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                params![name],
                |r| r.get(0),
            )
        };

        if has_table("notification_rules")? {
            ensure_column(
                tx_conn,
                "notification_rules",
                "last_triggered_at",
                "INTEGER",
            )?;
            ensure_column(tx_conn, "notification_rules", "alert_reported", "TEXT")?;
            ensure_column(
                tx_conn,
                "notification_rules",
                "alert_pending_since",
                "INTEGER",
            )?;
        }

        if has_table("notification_delivery_log")? {
            ensure_column(
                tx_conn,
                "notification_delivery_log",
                "next_attempt_at",
                "INTEGER NOT NULL DEFAULT 0",
            )?;
            ensure_column(
                tx_conn,
                "notification_delivery_log",
                "claim_token",
                "TEXT NOT NULL DEFAULT ''",
            )?;
            ensure_column(
                tx_conn,
                "notification_delivery_log",
                "lease_until",
                "INTEGER",
            )?;
            ensure_column(
                tx_conn,
                "notification_delivery_log",
                "updated_at",
                "INTEGER NOT NULL DEFAULT 0",
            )?;
            tx_conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_delivery_log_notification
                    ON notification_delivery_log(notification_id);
                 CREATE INDEX IF NOT EXISTS idx_delivery_log_due
                    ON notification_delivery_log(status, next_attempt_at, lease_until);
                 CREATE INDEX IF NOT EXISTS idx_delivery_log_channel_id_desc
                    ON notification_delivery_log(channel_id, id DESC);",
            )?;
        }
        Ok(())
    })
}

pub(crate) fn ensure_pending_actions_schema_invariants(conn: &Connection) -> anyhow::Result<()> {
    ensure_column(conn, "pending_actions", "job_unit", "TEXT")?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_pending_actions_job_unit ON pending_actions(job_unit)",
        [],
    )?;
    Ok(())
}

/// Indexes behind the audit, approval and metrics queries. The approval filters
/// index the same `COALESCE` expression the queries use, because a plain
/// `status` index cannot serve it.
pub(crate) const HOT_QUERY_INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_audit_log_action_created
        ON admin_audit_log(action, created_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_audit_log_username_created
        ON admin_audit_log(username, created_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_audit_log_action_username_created
        ON admin_audit_log(action, username, created_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_pending_actions_created_id
        ON pending_actions(created_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_pending_actions_coalesce_status_created_id
        ON pending_actions(COALESCE(status, 'pending'), created_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_pending_actions_coalesce_status_source_action
        ON pending_actions(COALESCE(status, 'pending'), source, action)",
];

/// Queries return the same rows without these indexes, only slower, so a
/// failure is logged and does not stop startup.
pub(crate) fn ensure_hot_query_indexes(conn: &Connection) {
    for ddl in HOT_QUERY_INDEXES {
        if let Err(error) = conn.execute_batch(ddl) {
            tracing::warn!(%error, ddl, "Could not create a query index");
        }
    }
}

pub fn ensure_mediaflow_schema_invariants(conn: &Connection) -> anyhow::Result<()> {
    let table_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'mediaflow_queue')",
        [],
        |r| r.get(0),
    )?;
    if !table_exists {
        conn.execute_batch(
            r#"CREATE TABLE IF NOT EXISTS mediaflow_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                status TEXT DEFAULT 'PENDING_APPROVAL',
                original_codec TEXT DEFAULT '',
                original_size INTEGER DEFAULT 0,
                new_codec TEXT DEFAULT '',
                new_size INTEGER DEFAULT 0,
                error_log TEXT DEFAULT '',
                source_dev INTEGER,
                source_ino INTEGER,
                source_size INTEGER,
                source_mtime_sec INTEGER,
                source_mtime_nsec INTEGER,
                source_fingerprint TEXT NOT NULL DEFAULT '',
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );"#,
        )?;
    }

    let has_table_unique: bool = {
        let mut stmt = conn.prepare("PRAGMA index_list(mediaflow_queue)")?;
        let mut found = false;
        let rows = stmt.query_map([], |row| {
            let unique: i64 = row.get(2)?;
            let origin: String = row.get(3)?;
            let partial: i64 = row.get(4)?;
            Ok((unique, origin, partial))
        })?;
        for item in rows.flatten() {
            if item.0 == 1 && (item.1 == "u" || item.2 == 0) {
                found = true;
                break;
            }
        }
        found
    };

    if has_table_unique {
        run_atomic_migration_tx(conn, |tx_conn| {
            let existing_cols: std::collections::HashSet<String> = {
                let mut stmt = tx_conn.prepare("PRAGMA table_info(mediaflow_queue)")?;
                let cols = stmt
                    .query_map([], |row| row.get::<_, String>(1))?
                    .filter_map(Result::ok)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                cols
            };
            let opt_col = |name: &str, fallback: &str| -> String {
                if existing_cols.contains(name) {
                    name.to_string()
                } else {
                    fallback.to_string()
                }
            };
            let select_sql = format!(
                "INSERT INTO mediaflow_queue_v2 (
                    id, file_path, status, original_codec, original_size,
                    new_codec, new_size, error_log,
                    source_dev, source_ino, source_size,
                    source_mtime_sec, source_mtime_nsec, source_fingerprint,
                    created_at, updated_at
                )
                SELECT
                    id, file_path, status, original_codec, original_size,
                    new_codec, new_size, error_log,
                    {}, {}, {}, {}, {}, {},
                    created_at, updated_at
                FROM mediaflow_queue;",
                opt_col("source_dev", "NULL"),
                opt_col("source_ino", "NULL"),
                opt_col("source_size", "NULL"),
                opt_col("source_mtime_sec", "NULL"),
                opt_col("source_mtime_nsec", "NULL"),
                opt_col("source_fingerprint", "''"),
            );
            tx_conn.execute_batch(
                r#"DROP TABLE IF EXISTS mediaflow_queue_v2;
                CREATE TABLE mediaflow_queue_v2 (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    file_path TEXT NOT NULL,
                    status TEXT DEFAULT 'PENDING_APPROVAL',
                    original_codec TEXT DEFAULT '',
                    original_size INTEGER DEFAULT 0,
                    new_codec TEXT DEFAULT '',
                    new_size INTEGER DEFAULT 0,
                    error_log TEXT DEFAULT '',
                    source_dev INTEGER,
                    source_ino INTEGER,
                    source_size INTEGER,
                    source_mtime_sec INTEGER,
                    source_mtime_nsec INTEGER,
                    source_fingerprint TEXT NOT NULL DEFAULT '',
                    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                    updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
                );"#,
            )?;
            tx_conn.execute_batch(&select_sql)?;
            tx_conn.execute_batch(
                "DROP TABLE mediaflow_queue;
                 ALTER TABLE mediaflow_queue_v2 RENAME TO mediaflow_queue;",
            )?;
            Ok(())
        })?;
    }

    ensure_column(conn, "mediaflow_queue", "source_dev", "INTEGER")?;
    ensure_column(conn, "mediaflow_queue", "source_ino", "INTEGER")?;
    ensure_column(conn, "mediaflow_queue", "source_size", "INTEGER")?;
    ensure_column(conn, "mediaflow_queue", "source_mtime_sec", "INTEGER")?;
    ensure_column(conn, "mediaflow_queue", "source_mtime_nsec", "INTEGER")?;
    ensure_column(
        conn,
        "mediaflow_queue",
        "source_fingerprint",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    // Deduplicate any pre-existing duplicate active rows before creating the partial unique index.
    conn.execute(
        "UPDATE mediaflow_queue
         SET status = 'SUPERSEDED',
             error_log = CASE
                 WHEN COALESCE(error_log, '') = '' THEN 'Superseded duplicate active queue entry during schema migration'
                 ELSE error_log
             END,
             updated_at = CURRENT_TIMESTAMP
         WHERE status IN ('PENDING_APPROVAL', 'APPROVED', 'PROCESSING')
           AND id NOT IN (
               SELECT MAX(id)
               FROM mediaflow_queue
               WHERE status IN ('PENDING_APPROVAL', 'APPROVED', 'PROCESSING')
               GROUP BY file_path
           )",
        [],
    )?;

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_mediaflow_status ON mediaflow_queue(status)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_mediaflow_file_path ON mediaflow_queue(file_path)",
        [],
    )?;
    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_mediaflow_active_file_path ON mediaflow_queue(file_path) WHERE status IN ('PENDING_APPROVAL', 'APPROVED', 'PROCESSING')",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{audit_queries_for, query_audit_log_with_connection};
    use crate::pending_actions::query_pending_actions_with_connection;
    use crate::tests::TEST_DB_MUTEX;
    use std::time::{Duration, Instant};

    /// The query code this change replaced, kept as the reference for the
    /// parity test and the benchmark.
    mod before {
        use crate::audit::AuditEntry;
        use crate::pending_actions::{map_pending_action_row, PendingAction};
        use rusqlite::{params, Connection};

        fn pending_actions_has_job_unit(conn: &Connection) -> bool {
            conn.prepare("PRAGMA table_info(pending_actions)")
                .and_then(|mut stmt| {
                    let mut rows = stmt.query([])?;
                    while let Some(row) = rows.next()? {
                        let name: String = row.get(1)?;
                        if name.eq_ignore_ascii_case("job_unit") {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })
                .unwrap_or(false)
        }

        fn pending_action_select_columns(conn: &Connection) -> &'static str {
            if pending_actions_has_job_unit(conn) {
                "id, COALESCE(classification, 'warn'), COALESCE(source, ''), COALESCE(action, ''), COALESCE(reason, ''), COALESCE(status, 'pending'), COALESCE(CAST(created_at AS TEXT), ''), CAST(resolved_at AS TEXT), resolved_by, execution_log, NULLIF(TRIM(COALESCE(job_unit, '')), '')"
            } else {
                "id, COALESCE(classification, 'warn'), COALESCE(source, ''), COALESCE(action, ''), COALESCE(reason, ''), COALESCE(status, 'pending'), COALESCE(CAST(created_at AS TEXT), ''), CAST(resolved_at AS TEXT), resolved_by, execution_log, NULL"
            }
        }

        pub(super) fn query_pending_actions(
            conn: &Connection,
            status_filter: &str,
            limit: i64,
            offset: i64,
        ) -> anyhow::Result<(Vec<PendingAction>, i64)> {
            let limit = if limit <= 0 { 50 } else { limit.clamp(1, 500) };
            let offset = offset.max(0);
            let predicate = match status_filter {
            "all" | "" => "1 = 1",
            "pending" => "COALESCE(status, 'pending') = 'pending'",
            "approved_history" => {
                "COALESCE(status, 'pending') IN ('approved', 'queued', 'executed', 'failed', 'unavailable')"
            }
            "approved" | "queued" | "rejected" | "executed" | "failed" | "unavailable" => {
                "COALESCE(status, 'pending') = ?"
            }
            _ => anyhow::bail!("Invalid status filter"),
        };
            let mut bindings = Vec::<rusqlite::types::Value>::new();
            if predicate.ends_with("= ?") {
                bindings.push(status_filter.to_owned().into());
            }
            let total = conn.query_row(
                &format!("SELECT COUNT(*) FROM pending_actions WHERE {predicate}"),
                rusqlite::params_from_iter(bindings.iter()),
                |row| row.get::<_, i64>(0),
            )?;
            bindings.push(limit.into());
            bindings.push(offset.into());
            let cols = pending_action_select_columns(conn);
            let mut stmt = conn.prepare(&format!(
            "SELECT {cols} FROM pending_actions WHERE {predicate} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
        ))?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(bindings.iter()),
                map_pending_action_row,
            )?;
            Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
        }

        pub(super) fn query_audit_log(
            conn: &Connection,
            limit: i64,
            offset: i64,
            action: &str,
            username: &str,
        ) -> anyhow::Result<(Vec<AuditEntry>, i64)> {
            let mut where_sql = String::from("WHERE 1=1");
            let mut bind_vals: Vec<String> = Vec::new();
            if !action.is_empty() {
                bind_vals.push(action.to_string());
                where_sql.push_str(&format!(" AND action = ?{}", bind_vals.len()));
            }
            if !username.is_empty() {
                bind_vals.push(username.to_string());
                where_sql.push_str(&format!(" AND username = ?{}", bind_vals.len()));
            }

            let count_sql = format!("SELECT COUNT(*) FROM admin_audit_log {}", where_sql);
            let total: i64 = match bind_vals.len() {
                0 => conn.query_row(&count_sql, [], |r| r.get(0))?,
                1 => conn.query_row(&count_sql, params![bind_vals[0]], |r| r.get(0))?,
                _ => conn.query_row(&count_sql, params![bind_vals[0], bind_vals[1]], |r| {
                    r.get(0)
                })?,
            };

            let list_sql = format!(
            "SELECT id, user_id, username, action, target_type, target_id, detail, ip_address, user_agent, COALESCE(CAST(created_at AS TEXT), '') \
             FROM admin_audit_log {} ORDER BY created_at DESC LIMIT {} OFFSET {}",
            where_sql,
            limit,
            offset.max(0)
        );

            let mut stmt = conn.prepare(&list_sql)?;
            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<AuditEntry> {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    username: r.get(2)?,
                    action: r.get(3)?,
                    target_type: r.get(4)?,
                    target_id: r.get(5)?,
                    detail: r.get(6)?,
                    ip_address: r.get(7)?,
                    user_agent: r.get(8)?,
                    created_at: r.get(9)?,
                    ..AuditEntry::default()
                })
            };

            let mut entries = Vec::new();
            match bind_vals.len() {
                0 => {
                    for row in stmt.query_map([], map_row)? {
                        entries.push(row?);
                    }
                }
                1 => {
                    for row in stmt.query_map(params![bind_vals[0]], map_row)? {
                        entries.push(row?);
                    }
                }
                _ => {
                    for row in stmt.query_map(params![bind_vals[0], bind_vals[1]], map_row)? {
                        entries.push(row?);
                    }
                }
            }

            Ok((entries, total))
        }
    }

    /// Runs `check` against a database created by the real `init_db`.
    fn with_initialized_db(check: impl FnOnce(&Connection)) {
        let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("DB_PATH", ":memory:");
        crate::init_db().unwrap();
        check(&crate::get_conn().unwrap());
    }

    fn fill(conn: &Connection, audit_rows: i64, action_rows: i64) {
        conn.execute(
            "WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL SELECT i + 1 FROM seq WHERE i + 1 < ?1)
             INSERT INTO admin_audit_log (user_id, username, action, target_type, target_id, detail,
                 ip_address, user_agent, created_at)
             SELECT i % 9, 'user' || (i % 9), 'action_' || (i % 25), 'package', 'app-' || (i % 80),
                 'Operator changed the configuration of an application', '192.0.2.10',
                 'Mozilla/5.0 (X11; Linux x86_64)', datetime(1767225600 + (i / 3) * 400, 'unixepoch')
             FROM seq",
            params![audit_rows],
        )
        .unwrap();
        conn.execute(
            "WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL SELECT i + 1 FROM seq WHERE i + 1 < ?1)
             INSERT INTO pending_actions (classification, source, action, reason, status, created_at,
                 execution_log, job_unit)
             SELECT 'warn', CASE i % 3 WHEN 0 THEN 'FlowAI' ELSE 'af-heal' END,
                 'systemctl restart app-' || (i % 200), 'The service stopped responding',
                 CASE WHEN i % 250 = 0 THEN 'pending' WHEN i % 10 = 1 THEN 'rejected'
                      WHEN i % 10 = 2 THEN 'failed' ELSE 'executed' END,
                 datetime(1767225600 + (i / 2) * 700, 'unixepoch'), 'done', NULL
             FROM seq",
            params![action_rows],
        )
        .unwrap();
    }

    fn drop_hot_query_indexes(conn: &Connection) {
        for ddl in HOT_QUERY_INDEXES {
            let name = ddl.split_whitespace().nth(5).unwrap();
            conn.execute_batch(&format!("DROP INDEX {name}")).unwrap();
        }
    }

    const AUDIT_FILTERS: [(&str, &str); 4] = [
        ("", ""),
        ("action_7", ""),
        ("", "user4"),
        ("action_7", "user4"),
    ];
    const STATUS_FILTERS: [&str; 4] = ["all", "pending", "approved_history", "rejected"];

    #[test]
    fn query_indexes_can_be_created_again_on_an_existing_database() {
        with_initialized_db(|conn| {
            let indexes = || -> Vec<String> {
                conn.prepare("SELECT name FROM sqlite_master WHERE type = 'index' ORDER BY name")
                    .unwrap()
                    .query_map([], |row| row.get(0))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap()
            };
            let created = indexes();
            for ddl in HOT_QUERY_INDEXES {
                let name = ddl.split_whitespace().nth(5).unwrap();
                assert!(created.iter().any(|index| index == name), "{name}");
            }
            ensure_hot_query_indexes(conn);
            assert_eq!(indexes(), created);
            let version: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_versions", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 32, "indexes are not a schema migration");
        });
        // A database without these tables still starts.
        ensure_hot_query_indexes(&Connection::open_in_memory().unwrap());
    }

    #[test]
    fn audit_queries_are_answered_from_indexes() {
        with_initialized_db(|conn| {
            let plan = |sql: &str| -> String {
                let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
                let bindings = vec!["1"; stmt.parameter_count()];
                let steps = stmt
                    .query_map(rusqlite::params_from_iter(bindings), |r| {
                        r.get::<_, String>(3)
                    })
                    .unwrap();
                steps
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap()
                    .join(" | ")
            };
            for ((action, username), page_index, count_index) in [
                (AUDIT_FILTERS[0], "idx_audit_log_created", "COVERING INDEX"),
                (
                    AUDIT_FILTERS[1],
                    "idx_audit_log_action_created",
                    "COVERING INDEX",
                ),
                (
                    AUDIT_FILTERS[2],
                    "idx_audit_log_username_created",
                    "COVERING INDEX",
                ),
                (
                    AUDIT_FILTERS[3],
                    "idx_audit_log_action_username_created",
                    "COVERING INDEX idx_audit_log_action_username_created",
                ),
            ] {
                let (count_sql, page_sql) = audit_queries_for(action, username);
                let page = plan(page_sql);
                assert!(page.contains(page_index), "{page}");
                assert!(!page.contains("TEMP B-TREE"), "{page}");
                let count = plan(count_sql);
                assert!(count.contains(count_index), "{count}");
            }
        });
    }

    #[test]
    fn indexed_queries_return_what_the_unindexed_ones_did() {
        with_initialized_db(|conn| {
            fill(conn, 2_000, 1_000);
            let audit: Vec<_> = AUDIT_FILTERS
                .iter()
                .flat_map(|filter| [(filter, 50, 0), (filter, 7, 3), (filter, 50, 5_000)])
                .map(|((action, username), limit, offset)| {
                    query_audit_log_with_connection(conn, limit, offset, action, username).unwrap()
                })
                .collect();
            let actions: Vec<_> = STATUS_FILTERS
                .iter()
                .flat_map(|status| [(status, 50, 0), (status, 7, 3), (status, 50, 5_000)])
                .map(|(status, limit, offset)| {
                    query_pending_actions_with_connection(conn, status, limit, offset).unwrap()
                })
                .collect();
            drop_hot_query_indexes(conn);
            let mut audit = audit.into_iter();
            for (filter_idx, (action, user_filter)) in AUDIT_FILTERS.into_iter().enumerate() {
                for (limit, offset) in [(50, 0), (7, 3), (50, 5_000)] {
                    let expected =
                        before::query_audit_log(conn, limit, offset, action, user_filter).unwrap();
                    assert_eq!(
                        audit.next().unwrap(),
                        expected,
                        "audit filter #{filter_idx} (limit={limit}, offset={offset})"
                    );
                }
            }
            let mut actions = actions.into_iter();
            for status in STATUS_FILTERS {
                for (limit, offset) in [(50, 0), (7, 3), (50, 5_000)] {
                    let expected =
                        before::query_pending_actions(conn, status, limit, offset).unwrap();
                    assert_eq!(actions.next().unwrap(), expected, "{status}");
                }
            }
        });
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_2c_audit_and_pending_queries() {
        const RUNS: u32 = 50;
        fn best(mut query: impl FnMut()) -> Duration {
            (0..5)
                .map(|_| {
                    let started = Instant::now();
                    for _ in 0..RUNS {
                        query();
                    }
                    started.elapsed()
                })
                .min()
                .unwrap()
        }
        let report = |name: &str, was: Duration, now: Duration| {
            println!(
                "bench_2c {name:<44} BEFORE {:>9.1?}  AFTER {:>9.1?}  speedup {:.1}x",
                was / RUNS,
                now / RUNS,
                was.as_secs_f64() / now.as_secs_f64()
            );
        };
        with_initialized_db(|conn| {
            fill(conn, 20_000, 10_000);
            println!("20,000 audit rows, 10,000 approval rows, time per call:");
            let after_audit = AUDIT_FILTERS.map(|(action, username)| {
                best(|| {
                    query_audit_log_with_connection(conn, 50, 0, action, username).unwrap();
                })
            });
            let after_actions = STATUS_FILTERS.map(|status| {
                best(|| {
                    query_pending_actions_with_connection(conn, status, 50, 0).unwrap();
                })
            });
            drop_hot_query_indexes(conn);
            let mut totals = [Duration::ZERO; 4];
            for (filter_idx, ((action, user_filter), now)) in
                AUDIT_FILTERS.into_iter().zip(after_audit).enumerate()
            {
                let was = best(|| {
                    before::query_audit_log(conn, 50, 0, action, user_filter).unwrap();
                });
                report(
                    &format!("query_audit_log(filter #{filter_idx}, action={action:?})"),
                    was,
                    now,
                );
                totals[0] += was;
                totals[1] += now;
            }
            for (status, now) in STATUS_FILTERS.into_iter().zip(after_actions) {
                let was = best(|| {
                    before::query_pending_actions(conn, status, 50, 0).unwrap();
                });
                report(&format!("query_pending_actions({status:?})"), was, now);
                totals[2] += was;
                totals[3] += now;
            }
            report("query_audit_log, all filters", totals[0], totals[1]);
            report("query_pending_actions, all filters", totals[2], totals[3]);
        });
    }
}
