use af_models::crash::Mutex;
use chrono::Utc;
use once_cell::sync::Lazy;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};

// ─────────────────────────────────────────────────────────────────────────────
// SQLite Connection Pool, WAL PRAGMAs & Schema Migrations
// ─────────────────────────────────────────────────────────────────────────────

/// Hands connections back without an open transaction.
///
/// The pool has one writer. A crash between a plain `BEGIN` and its `COMMIT` would otherwise
/// return it in the middle of a transaction: every later write would join that transaction, and
/// all of them would be lost at the next restart.
#[derive(Debug)]
pub struct ConnectionManager(pub(crate) SqliteConnectionManager);

impl r2d2::ManageConnection for ConnectionManager {
    type Connection = Connection;
    type Error = rusqlite::Error;

    fn connect(&self) -> Result<Connection, rusqlite::Error> {
        self.0.connect()
    }

    fn is_valid(&self, conn: &mut Connection) -> Result<(), rusqlite::Error> {
        self.0.is_valid(conn)
    }

    /// Runs whenever a connection is returned to the pool, which drops a broken one.
    fn has_broken(&self, conn: &mut Connection) -> bool {
        if conn.is_autocommit() {
            return false;
        }
        tracing::error!("rolled back a database transaction that was left open");
        conn.execute_batch("ROLLBACK").is_err()
    }
}

pub(crate) static DB_POOL: Lazy<RwLock<Option<Pool<ConnectionManager>>>> =
    Lazy::new(|| RwLock::new(None));
pub(crate) static DB_READ_POOL: Lazy<RwLock<Option<Pool<ConnectionManager>>>> =
    Lazy::new(|| RwLock::new(None));
pub(crate) static DB_PATH_RESOLVED: Lazy<RwLock<String>> = Lazy::new(|| RwLock::new(String::new()));

pub fn try_resolve_db_path() -> anyhow::Result<String> {
    let default_fallback = env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .map(|exe_dir| exe_dir.join("data/aetherflow.sqlite"))
        })
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "aetherflow.sqlite".to_string());

    let resolved = af_models::try_resolve_active_db_path_from_env(None, &default_fallback)
        .map_err(|err| anyhow::anyhow!(err))?;
    let resolved_str = resolved.to_string_lossy().into_owned();
    if resolved_str != ":memory:" && !resolved_str.starts_with("file:") {
        if let Some(parent) = resolved.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
    }
    Ok(resolved_str)
}

pub fn resolve_db_path() -> String {
    let default_fallback = env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent()
                .map(|exe_dir| exe_dir.join("data/aetherflow.sqlite"))
        })
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "aetherflow.sqlite".to_string());

    let resolved = af_models::resolve_active_db_path_from_env(None, &default_fallback);
    let resolved_str = resolved.to_string_lossy().into_owned();
    if resolved_str != ":memory:" && !resolved_str.starts_with("file:") {
        if let Some(parent) = resolved.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
    }
    resolved_str
}

pub fn get_db_path() -> String {
    let current = DB_PATH_RESOLVED
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !current.is_empty() {
        return current;
    }
    resolve_db_path()
}

pub type DbConn = r2d2::PooledConnection<ConnectionManager>;

pub fn get_conn() -> anyhow::Result<DbConn> {
    let pool = DB_POOL
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Database pool not initialized"))?;
    pool.get()
        .map_err(|e| anyhow::anyhow!("Failed to acquire SQLite connection: {}", e))
}

/// Bounded, read-only WAL connections. The writer remains a pool of one.
/// Private in-memory test databases must use their original connection.
pub fn get_read_conn() -> anyhow::Result<DbConn> {
    let pool = DB_READ_POOL
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match pool {
        Some(pool) => pool
            .get()
            .map_err(|e| anyhow::anyhow!("Failed to acquire SQLite connection: {}", e)),
        None => get_conn(),
    }
}

/// Stands for everything committed to the database so far. Two equal values mean that
/// nothing was committed in between, by this process or by another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataVersion {
    /// SQLite only compares versions that the same connection has read.
    connection: u64,
    version: i64,
}

/// Reads nothing but [`data_version`], and never writes: SQLite does not count a
/// connection's own commits.
pub(crate) struct VersionProbe {
    db_path: String,
    /// The connection and the number that sets it apart from every other one.
    connection: Option<(u64, Connection)>,
}

pub(crate) static VERSION_PROBE: Mutex<Option<VersionProbe>> = Mutex::new(None);

impl VersionProbe {
    pub(crate) fn new(db_path: String) -> Self {
        Self {
            db_path,
            connection: None,
        }
    }

    fn connect(&self) -> rusqlite::Result<(u64, Connection)> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(750))?;
        Ok((NEXT_ID.fetch_add(1, Ordering::Relaxed), conn))
    }

    fn read(&mut self) -> rusqlite::Result<DataVersion> {
        self.read_with(|conn| {
            conn.prepare_cached("PRAGMA data_version")?
                .query_row([], |row| row.get(0))
        })
    }

    /// An error or a crash in `query` drops the connection. The next one has a new number,
    /// so nothing that was read before can match it.
    fn read_with(
        &mut self,
        query: impl FnOnce(&Connection) -> rusqlite::Result<i64>,
    ) -> rusqlite::Result<DataVersion> {
        let (id, conn) = match self.connection.take() {
            Some(connection) => connection,
            None => self.connect()?,
        };
        let version = query(&conn)?;
        self.connection = Some((id, conn));
        Ok(DataVersion {
            connection: id,
            version,
        })
    }
}

/// Costs microseconds, unlike reading again what may have changed. Fails for an
/// in-memory database, whose commits other connections cannot see.
pub fn data_version() -> anyhow::Result<DataVersion> {
    let mut probe = VERSION_PROBE.lock().unwrap_or_else(|e| e.into_inner());
    let probe = probe
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("No database file to watch"))?;
    Ok(probe.read()?)
}

/// Hot queries use `prepare_cached`. The rusqlite default of 16 statements is
/// fewer than the distinct queries one connection serves, so it would evict
/// them again before they are reused.
const STATEMENT_CACHE_CAPACITY: usize = 64;

pub(crate) fn build_read_pool(db_path: &str) -> anyhow::Result<Pool<ConnectionManager>> {
    let manager = SqliteConnectionManager::file(db_path)
        .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
        .with_init(|conn| {
            conn.busy_timeout(Duration::from_millis(750))?;
            conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
            conn.execute_batch(
                "PRAGMA query_only=ON; PRAGMA foreign_keys=ON; PRAGMA cache_size=-32000; \
                 PRAGMA temp_store=MEMORY; PRAGMA mmap_size=268435456;",
            )
        });
    Ok(Pool::builder()
        .max_size(8)
        .min_idle(Some(1))
        .connection_timeout(Duration::from_secs(2))
        .build(ConnectionManager(manager))?)
}

pub(crate) fn apply_pragmas(conn: &Connection) {
    conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
    let pragmas = [
        "PRAGMA journal_mode=WAL;",
        "PRAGMA synchronous=NORMAL;",
        "PRAGMA busy_timeout=5000;",
        "PRAGMA cache_size=-64000;",
        "PRAGMA foreign_keys=ON;",
        "PRAGMA temp_store=MEMORY;",
        "PRAGMA mmap_size=268435456;",
    ];
    for p in pragmas {
        if let Err(e) = conn.execute_batch(p) {
            tracing::warn!(pragma = p, error = %e, "PRAGMA execution warning");
        }
    }
}

pub(crate) fn run_atomic_migration_tx<F, R>(conn: &Connection, f: F) -> anyhow::Result<R>
where
    F: FnOnce(&Connection) -> anyhow::Result<R>,
{
    if conn.is_autocommit() {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    } else {
        conn.execute_batch("SAVEPOINT af_migrate;")?;
        match f(conn) {
            Ok(out) => {
                conn.execute_batch("RELEASE SAVEPOINT af_migrate;")?;
                Ok(out)
            }
            Err(err) => {
                let _ = conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT af_migrate; RELEASE SAVEPOINT af_migrate;",
                );
                Err(err)
            }
        }
    }
}

pub(crate) fn migrate(
    conn: &Connection,
    version: i32,
    description: &str,
    stmts: &[&str],
) -> anyhow::Result<()> {
    run_atomic_migration_tx(conn, |tx_conn| {
        let count: i32 = tx_conn.query_row(
            "SELECT COUNT(*) FROM schema_versions WHERE version = ?1",
            params![version],
            |r| r.get(0),
        )?;
        if count > 0 {
            return Ok(());
        }

        for stmt in stmts {
            if let Err(err) = tx_conn.execute_batch(stmt) {
                let msg = err.to_string().to_ascii_lowercase();
                if msg.contains("duplicate column name") || msg.contains("already exists") {
                    tracing::info!(version, "migration DDL already applied");
                    continue;
                }
                tracing::error!(version, error = %err, "migration failed");
                return Err(err.into());
            }
        }

        tx_conn.execute(
            "INSERT INTO schema_versions (version, description) VALUES (?1, ?2)",
            params![version, description],
        )?;
        tracing::info!(version, description, "migration applied");
        Ok(())
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Health Check & Data Pruning
// ─────────────────────────────────────────────────────────────────────────────

pub fn db_readiness_check() -> anyhow::Result<i64> {
    let start = Instant::now();
    let conn = get_read_conn()?;
    let _: Option<i32> = conn
        .query_row("SELECT 1 FROM users LIMIT 1", [], |row| row.get(0))
        .optional()?;
    Ok(start.elapsed().as_millis() as i64)
}

pub fn db_health_check() -> anyhow::Result<serde_json::Value> {
    let start = Instant::now();
    let conn = get_read_conn()?;
    let _: Option<i32> = conn
        .query_row("SELECT 1 FROM users LIMIT 1", [], |row| row.get(0))
        .optional()?;
    let latency_ms = start.elapsed().as_millis() as i64;

    let tables = [
        "users",
        "active_sessions",
        "oidc_clients",
        "notifications",
        "metrics_history",
    ];
    let mut counts = HashMap::new();
    for tbl in tables {
        let query_sql = format!("SELECT COUNT(*) FROM {}", tbl);
        if let Ok(cnt) = conn.query_row(&query_sql, [], |row| row.get::<_, i64>(0)) {
            counts.insert(tbl.to_string(), cnt);
        }
    }

    // A WAL frame occupies its database page plus a 24-byte frame header.
    // Measuring the file avoids a checkpoint on the writer connection.
    let path: String = conn.query_row("PRAGMA database_list", [], |row| row.get(2))?;
    let page_size: u64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    let wal_pages = if path.is_empty() {
        0
    } else {
        match fs::metadata(format!("{path}-wal")) {
            Ok(wal) => wal.len().saturating_sub(32) / (page_size + 24),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        }
    };

    Ok(serde_json::json!({
        "status": "healthy",
        "latency_ms": latency_ms,
        "table_counts": counts,
        "wal_pages": wal_pages,
    }))
}

pub const PRUNE_METRICS_HISTORY_SQL: &str =
    "DELETE FROM metrics_history WHERE julianday(timestamp) < julianday('now', '-90 days')";

pub fn has_unexpired_active_session(
    conn: &Connection,
    jti: &str,
    user_id: i64,
    now: i64,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM active_sessions WHERE jti = ?1 AND user_id = ?2 AND unixepoch(expires_at, 'auto') > ?3)",
        params![jti, user_id, now],
        |row| row.get(0),
    )
}

/// When the session ends by itself, in Unix seconds. `None` when it is not active.
pub fn active_session_end(
    conn: &Connection,
    jti: &str,
    user_id: i64,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT unixepoch(expires_at, 'auto') FROM active_sessions WHERE jti = ?1 AND user_id = ?2",
        params![jti, user_id],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
}

pub fn prune_expired_active_sessions(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM active_sessions WHERE unixepoch(expires_at, 'auto') <= ?1",
        params![now],
    )
}

pub const PRUNE_NOTIFICATION_DELIVERY_LOG_SQL: &str =
    "DELETE FROM notification_delivery_log WHERE status IN ('delivered', 'failed', 'uncertain') AND replace(CAST(created_at AS TEXT), 'T', ' ') < datetime('now', '-90 days')";

/// Read notifications go after 30 days, unread ones after 90.
///
/// A broadcast (`user_id IS NULL`) counts as read once everyone who can sign in
/// has read it; peer accounts never do, so they are left out. A notification
/// that still has to be delivered stays, because the delivery needs its text.
const PRUNE_NOTIFICATIONS_SQL: &str = "
    DELETE FROM notifications
    WHERE replace(CAST(created_at AS TEXT), 'T', ' ') < datetime('now', '-30 days')
      AND (
          replace(CAST(created_at AS TEXT), 'T', ' ') < datetime('now', '-90 days')
          OR COALESCE(read, 0) != 0
          OR (user_id IS NULL AND NOT EXISTS (
              SELECT 1 FROM users u
              WHERE LOWER(TRIM(COALESCE(u.account_type, ''))) != 'peer'
                AND NOT EXISTS (
                    SELECT 1 FROM notification_reads nr
                    WHERE nr.notification_id = notifications.id AND nr.user_id = u.id
                )
          ))
      )
      AND NOT EXISTS (
          SELECT 1 FROM notification_delivery_log d
          WHERE d.notification_id = notifications.id AND d.status IN ('pending', 'sending')
      )";

const PRUNE_NOTIFICATION_READS_SQL: &str = "
    DELETE FROM notification_reads
    WHERE NOT EXISTS (SELECT 1 FROM notifications n WHERE n.id = notification_id)";

/// The name of a cleanup that failed, and the error.
type PruneFailure = (&'static str, String);

/// When each failing cleanup was last logged, and with which error.
static LOGGED_PRUNE_FAILURES: Lazy<Mutex<HashMap<&'static str, (String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Pruning runs every 15 minutes, so the same failure is logged once a day.
const PRUNE_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

pub fn prune_expired_data() {
    let failures = match get_conn() {
        Ok(conn) => prune_expired_data_with_connection(&conn),
        Err(error) => vec![("database connection", error.to_string())],
    };
    let now = Instant::now();
    let mut logged = LOGGED_PRUNE_FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (cleanup, error) in failures {
        if should_log_prune_failure(&mut logged, cleanup, &error, now) {
            tracing::warn!(cleanup, %error, "Database cleanup failed");
        }
    }
}

fn should_log_prune_failure(
    logged: &mut HashMap<&'static str, (String, Instant)>,
    cleanup: &'static str,
    error: &str,
    now: Instant,
) -> bool {
    if logged.get(cleanup).is_some_and(|(last_error, at)| {
        last_error == error && now.duration_since(*at) < PRUNE_FAILURE_LOG_INTERVAL
    }) {
        return false;
    }
    logged.insert(cleanup, (error.to_string(), now));
    true
}

/// Runs every pruning statement in one transaction, so the batch is one WAL
/// commit. The statements stay independent: SQLite undoes only the one that
/// fails. Returns the ones that failed.
pub(crate) fn prune_expired_data_with_connection(conn: &Connection) -> Vec<PruneFailure> {
    let mut failures = Vec::new();
    let tx = match rusqlite::Transaction::new_unchecked(
        conn,
        rusqlite::TransactionBehavior::Immediate,
    ) {
        Ok(tx) => Some(tx),
        Err(error) => {
            failures.push(("shared transaction", error.to_string()));
            None
        }
    };
    let now = Utc::now();
    let now_rfc3339 = now.to_rfc3339();
    let mut check = |cleanup: &'static str, result: rusqlite::Result<usize>| {
        if let Err(error) = result {
            failures.push((cleanup, error.to_string()));
        }
    };
    let param_queries = [
        // Retain used = 1 authorization-code tombstones until expires_at for RFC 6749 §4.1.2 reuse detection.
        (
            "oidc_auth_codes",
            "DELETE FROM oidc_auth_codes WHERE expires_at < ?1",
        ),
        (
            "oidc_device_codes",
            "DELETE FROM oidc_device_codes WHERE expires_at < ?1",
        ),
        (
            "oidc_refresh_tokens",
            "DELETE FROM oidc_refresh_tokens WHERE expires_at < ?1",
        ),
    ];
    for (cleanup, query_sql) in param_queries {
        check(cleanup, conn.execute(query_sql, params![now_rfc3339]));
    }
    check(
        "active_sessions",
        prune_expired_active_sessions(conn, now.timestamp()),
    );
    check(
        "mfa_challenges",
        conn.execute(
            "DELETE FROM mfa_challenges WHERE expires_at <= ?1",
            params![now.timestamp()],
        ),
    );

    let static_queries = [
        ("revoked_tokens", "DELETE FROM revoked_tokens WHERE expires_at IS NOT NULL AND TRIM(expires_at) != '' AND datetime(expires_at) IS NOT NULL AND datetime(expires_at) <= datetime('now')"),
        ("metrics_history", PRUNE_METRICS_HISTORY_SQL),
        ("app_network_usage", crate::PRUNE_APP_NETWORK_USAGE_SQL),
        ("login_history", "DELETE FROM login_history WHERE replace(CAST(created_at AS TEXT), 'T', ' ') < datetime('now', '-90 days')"),
        ("streaming_bandwidth_samples", "DELETE FROM streaming_bandwidth_samples WHERE replace(CAST(timestamp AS TEXT), 'T', ' ') < datetime('now', '-90 days')"),
        ("notification_delivery_log", PRUNE_NOTIFICATION_DELIVERY_LOG_SQL),
        ("notifications", PRUNE_NOTIFICATIONS_SQL),
        ("notification_reads", PRUNE_NOTIFICATION_READS_SQL),
    ];
    for (cleanup, query_sql) in static_queries {
        check(cleanup, conn.execute(query_sql, []));
    }
    if let Some(tx) = tx {
        // A full disk or an I/O error ends the transaction by itself. Whatever
        // ran after that has already been committed on its own.
        if !conn.is_autocommit() {
            check("commit", tx.commit().map(|()| 0));
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TEST_DB_MUTEX;

    const TABLES: &str = "
        CREATE TABLE oidc_auth_codes (expires_at TEXT);
        CREATE TABLE oidc_refresh_tokens (expires_at TEXT);
        CREATE TABLE active_sessions (expires_at TEXT);
        CREATE TABLE mfa_challenges (expires_at INTEGER);
        CREATE TABLE revoked_tokens (expires_at TEXT);
        CREATE TABLE metrics_history (timestamp TEXT);
        CREATE TABLE app_network_usage (hour_start INTEGER);
        CREATE TABLE login_history (created_at TEXT);
        CREATE TABLE streaming_bandwidth_samples (timestamp TEXT);
        CREATE TABLE notification_delivery_log (
            status TEXT, created_at TEXT, notification_id INTEGER);
        CREATE TABLE users (id INTEGER, account_type TEXT);
        CREATE TABLE notifications (
            id INTEGER, user_id INTEGER, read BOOLEAN, created_at TEXT);
        CREATE TABLE notification_reads (notification_id INTEGER, user_id INTEGER);
        INSERT INTO metrics_history VALUES ('2001-01-01 00:00:00'), (datetime('now'));
        INSERT INTO login_history VALUES ('2001-01-01T00:00:00Z'), (datetime('now'));
        INSERT INTO oidc_auth_codes VALUES ('2001-01-01T00:00:00Z'), ('9999-01-01T00:00:00Z');
        INSERT INTO notification_delivery_log VALUES
            ('delivered', '2001-01-01', 1), ('pending', '2001-01-01', 2);";

    fn count(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn temp_db_path(name: &str) -> std::path::PathBuf {
        env::temp_dir().join(format!(
            "af-{name}-{}-{}.sqlite",
            std::process::id(),
            rand::random::<u64>()
        ))
    }

    fn remove_db(path: &std::path::Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[test]
    fn a_crash_inside_a_transaction_does_not_break_the_only_writer() {
        let path = temp_db_path("crash");
        let pool = Pool::builder()
            .max_size(1)
            .build(ConnectionManager(SqliteConnectionManager::file(&path)))
            .unwrap();
        pool.get()
            .unwrap()
            .execute_batch("CREATE TABLE example (id INTEGER);")
            .unwrap();

        let crashing = pool.clone();
        let crashed = std::thread::spawn(move || {
            let conn = crashing.get().unwrap();
            conn.execute_batch("BEGIN IMMEDIATE; INSERT INTO example VALUES (1);")
                .unwrap();
            panic!("injected crash");
        });
        assert!(crashed.join().is_err());

        let conn = pool.get().unwrap();
        assert!(conn.is_autocommit());
        assert_eq!(count(&conn, "example"), 0, "half a transaction was kept");
        conn.execute_batch("BEGIN IMMEDIATE; INSERT INTO example VALUES (2); COMMIT;")
            .unwrap();
        // Another connection sees it, so it was really committed.
        assert_eq!(count(&Connection::open(&path).unwrap(), "example"), 1);
        drop(conn);
        drop(pool);
        remove_db(&path);
    }

    /// Commit frames in a WAL file, one for each transaction.
    fn wal_commits(wal: &[u8]) -> usize {
        let word = |at: usize| u32::from_be_bytes(wal[at..at + 4].try_into().unwrap());
        let frame = 24 + word(8) as usize;
        (32..wal.len())
            .step_by(frame)
            .filter(|at| word(at + 4) != 0)
            .count()
    }

    #[test]
    fn pruning_commits_once_and_a_failing_statement_does_not_undo_the_others() {
        let path = temp_db_path("prune");
        let conn = Connection::open(&path).unwrap();
        // `oidc_device_codes` is missing, and one table refuses deletes.
        conn.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; {TABLES}
             CREATE TRIGGER keep_logins BEFORE DELETE ON login_history
             BEGIN SELECT RAISE(ABORT, 'kept'); END;
             PRAGMA wal_checkpoint(TRUNCATE);"
        ))
        .unwrap();

        let failures = prune_expired_data_with_connection(&conn);

        let failed: Vec<_> = failures.iter().map(|(cleanup, _)| *cleanup).collect();
        assert_eq!(failed, ["oidc_device_codes", "login_history"]);
        assert!(failures[0].1.contains("no such table"), "{failures:?}");
        assert_eq!(failures[1].1, "kept");
        assert!(conn.is_autocommit());
        let wal = fs::read(format!("{}-wal", path.display())).unwrap();
        assert_eq!(wal_commits(&wal), 1);
        assert_eq!(count(&conn, "metrics_history"), 1);
        assert_eq!(count(&conn, "oidc_auth_codes"), 1);
        assert_eq!(count(&conn, "notification_delivery_log"), 1);
        assert_eq!(count(&conn, "login_history"), 2);
        drop(conn);
        remove_db(&path);
    }

    #[test]
    fn the_same_cleanup_failure_is_logged_once_a_day() {
        let mut logged = HashMap::new();
        let start = Instant::now();
        let mut log = |cleanup, error, hours: u64| {
            let now = start + Duration::from_secs(hours * 60 * 60);
            should_log_prune_failure(&mut logged, cleanup, error, now)
        };
        assert!(log("login_history", "disk full", 0));
        assert!(!log("login_history", "disk full", 1));
        assert!(log("mfa_challenges", "disk full", 1));
        assert!(log("login_history", "malformed", 2));
        assert!(!log("login_history", "malformed", 25));
        assert!(log("login_history", "malformed", 26));
    }

    #[test]
    fn a_rolled_back_transaction_does_not_stop_later_pruning() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(TABLES).unwrap();
        // Ends the shared transaction the way a full disk does.
        conn.execute_batch(
            "CREATE TRIGGER end_transaction BEFORE DELETE ON metrics_history
             BEGIN SELECT RAISE(ROLLBACK, 'disk full'); END;",
        )
        .unwrap();
        prune_expired_data_with_connection(&conn);
        assert!(conn.is_autocommit());
        assert_eq!(count(&conn, "metrics_history"), 2);
        assert_eq!(count(&conn, "login_history"), 1);
        assert_eq!(count(&conn, "notification_delivery_log"), 1);
    }

    #[test]
    fn the_data_version_changes_with_every_commit_and_every_connection() {
        let path = temp_db_path("data-version");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE example (id INTEGER)")
            .unwrap();
        let mut probe = VersionProbe::new(path.to_str().unwrap().into());
        let start = probe.read().unwrap();
        assert_eq!(probe.read().unwrap(), start);

        writer
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO example VALUES (1);")
            .unwrap();
        assert_eq!(probe.read().unwrap(), start);
        writer.execute_batch("COMMIT").unwrap();
        let committed = probe.read().unwrap();
        assert_ne!(committed, start);
        assert_eq!(probe.read().unwrap(), committed);

        // A replaced connection counts anew, so it must not match by chance.
        let mut replaced = VersionProbe::new(path.to_str().unwrap().into());
        assert_ne!(replaced.read().unwrap(), committed);
        drop((writer, probe, replaced));
        remove_db(&path);
    }

    #[test]
    fn nothing_read_before_a_failure_matches_the_data_version_after_it() {
        let path = temp_db_path("data-version-crash");
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE example (id INTEGER)")
            .unwrap();
        let probe = Mutex::new(VersionProbe::new(path.to_str().unwrap().into()));
        let read = || probe.lock().unwrap().read().unwrap();

        let before = read();
        let crash = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    probe
                        .lock()
                        .unwrap()
                        .read_with(|_| panic!("injected crash"))
                })
                .join()
        });
        assert!(crash.is_err());
        let after_crash = read();
        assert_ne!(after_crash, before);
        assert_eq!(read(), after_crash);

        assert!(probe
            .lock()
            .unwrap()
            .read_with(|_| Err(rusqlite::Error::InvalidQuery))
            .is_err());
        assert_ne!(read(), after_crash);
        drop(probe);
        remove_db(&path);
    }

    #[test]
    fn read_connections_use_the_tuned_pragmas() {
        let _guard = TEST_DB_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let path = temp_db_path("read-pragmas");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE example (id INTEGER)")
            .unwrap();
        let pool = build_read_pool(path.to_str().unwrap()).unwrap();
        {
            let conn = pool.get().unwrap();
            for (pragma, expected) in [
                ("query_only", 1),
                ("foreign_keys", 1),
                ("cache_size", -32_000),
                ("temp_store", 2),
                ("mmap_size", 268_435_456),
            ] {
                let value: i64 = conn
                    .query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
                    .unwrap();
                assert_eq!(value, expected, "{pragma}");
            }
        }
        drop(pool);
        remove_db(&path);
    }
}
