use af_models::crash::Mutex;
use chrono::Utc;
use rusqlite::{params, CachedStatement, Connection};

use crate::pool::{get_conn, get_read_conn};
pub use af_models::api_notifications::PendingAction;

// ─────────────────────────────────────────────────────────────────────────────
// Action Approval Gates
// ─────────────────────────────────────────────────────────────────────────────

/// A query for every column of [`PendingAction`], in the order that
/// [`map_pending_action_row`] reads them.
struct PendingActionSelect {
    current: &'static str,
    /// For a table created before the `job_unit` column was added.
    legacy: &'static str,
}

macro_rules! select_pending_actions {
    (@sql $job_unit:literal, $($tail:literal),+) => {
        concat!(
            "SELECT id, COALESCE(classification, 'warn'), COALESCE(source, ''), \
             COALESCE(action, ''), COALESCE(reason, ''), COALESCE(status, 'pending'), \
             COALESCE(CAST(created_at AS TEXT), ''), CAST(resolved_at AS TEXT), resolved_by, \
             execution_log, ",
            $job_unit,
            " FROM pending_actions ",
            $($tail),+
        )
    };
    ($($tail:literal),+) => {
        PendingActionSelect {
            current: select_pending_actions!(@sql "NULLIF(TRIM(COALESCE(job_unit, '')), '')", $($tail),+),
            legacy: select_pending_actions!(@sql "NULL", $($tail),+),
        }
    };
}

impl PendingActionSelect {
    /// Tries the current schema first, so only a legacy table costs a second attempt.
    fn prepare<'conn>(&self, conn: &'conn Connection) -> rusqlite::Result<CachedStatement<'conn>> {
        match conn.prepare_cached(self.current) {
            Err(error) if lacks_job_unit(&error) => conn.prepare_cached(self.legacy),
            prepared => prepared,
        }
    }
}

/// Whether a statement failed because this database has no `pending_actions.job_unit`.
fn lacks_job_unit(error: &rusqlite::Error) -> bool {
    let message = match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg,
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg,
        _ => return false,
    };
    message.contains("no such column: job_unit")
        || message.contains("no such table: pending_actions")
}

pub(crate) fn map_pending_action_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PendingAction> {
    Ok(PendingAction {
        id: r.get(0)?,
        classification: r.get(1)?,
        source: r.get(2)?,
        action: r.get(3)?,
        reason: r.get(4)?,
        status: r.get(5)?,
        created_at: r.get(6)?,
        resolved_at: r.get(7).ok().flatten(),
        resolved_by: r.get(8).ok().flatten(),
        execution_log: r.get(9).ok().flatten(),
        job_unit: r.get(10).ok().flatten(),
        extra: Default::default(),
    })
}

pub const MAX_PENDING_ACTIONS: i64 = 50;
pub const FLOWAI_MAX_PENDING_ACTIONS: i64 = 10;

#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueActionOutcome {
    Queued { action_id: i64 },
    SkippedSafe,
    AlreadyPending,
    CapacityReached { pending_count: i64, limit: i64 },
    DbError(String),
}

impl QueueActionOutcome {
    pub fn queued_action_id(&self) -> Option<i64> {
        match *self {
            Self::Queued { action_id } if action_id > 0 => Some(action_id),
            _ => None,
        }
    }
}

pub fn count_pending_actions() -> anyhow::Result<i64> {
    let conn = get_read_conn()?;
    count_pending_actions_with_connection(&conn)
}

/// The same total that a page of pending actions reports.
pub(crate) fn count_pending_actions_with_connection(conn: &Connection) -> anyhow::Result<i64> {
    let (_, total) = query_pending_actions_with_connection(conn, "pending", 1, 0)?;
    Ok(total)
}

static PENDING_ACTIONS_OBSERVER: Mutex<Option<fn(i64)>> = Mutex::new(None);

/// Calls `observer` with the new number of pending actions after every change that this
/// process makes to it. Today that is every change: the `af` command only reads them.
/// The dashboard's regular refresh corrects anything else. `observer` runs on the thread
/// that made the change, so it must not block.
pub fn observe_pending_actions(observer: fn(i64)) {
    *PENDING_ACTIONS_OBSERVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
}

/// Reports the number of pending actions after a committed change.
fn announce_pending_actions(conn: &Connection) {
    // Counting under the lock keeps the reports in order: the last one sees every
    // change that was committed before it.
    let observer = PENDING_ACTIONS_OBSERVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(observer) = *observer else {
        return;
    };
    match count_pending_actions_with_connection(conn) {
        Ok(total) => observer(total),
        Err(error) => tracing::warn!(%error, "Could not count the pending actions"),
    }
}

pub fn queue_action(
    classification: &str,
    source: &str,
    action: &str,
    reason: &str,
) -> QueueActionOutcome {
    queue_action_with_source_cap(classification, source, action, reason, false, None)
}

pub fn queue_action_if_not_pending(
    classification: &str,
    source: &str,
    action: &str,
    reason: &str,
) -> QueueActionOutcome {
    queue_action_with_source_cap(classification, source, action, reason, true, None)
}

pub fn queue_action_with_source_cap(
    classification: &str,
    source: &str,
    action: &str,
    reason: &str,
    deduplicate_pending: bool,
    source_cap: Option<i64>,
) -> QueueActionOutcome {
    if classification == "safe" {
        return QueueActionOutcome::SkippedSafe;
    }
    let mut conn = match get_conn() {
        Ok(conn) => conn,
        Err(err) => return QueueActionOutcome::DbError(err.to_string()),
    };
    let outcome = queue_action_with_connection(
        &mut conn,
        classification,
        source,
        action,
        reason,
        deduplicate_pending,
        source_cap,
    );
    if outcome.queued_action_id().is_some() {
        announce_pending_actions(&conn);
    }
    outcome
}

pub(crate) fn queue_action_with_connection(
    conn: &mut Connection,
    classification: &str,
    source: &str,
    action: &str,
    reason: &str,
    deduplicate_pending: bool,
    source_cap: Option<i64>,
) -> QueueActionOutcome {
    if classification == "safe" {
        return QueueActionOutcome::SkippedSafe;
    }
    // Invariant: optional dedup check, optional per-source cap, global pending count,
    // and insert share one IMMEDIATE transaction so competing writers cannot bypass
    // per-source caps or MAX_PENDING_ACTIONS, and Queued is returned only after commit
    // confirms a positive row ID.
    let tx = match conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(err) => return QueueActionOutcome::DbError(err.to_string()),
    };
    if deduplicate_pending {
        let already_pending = match tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_actions WHERE COALESCE(status, 'pending') = 'pending' AND source = ?1 AND action = ?2)",
            params![source, action],
            |r| r.get::<_, bool>(0),
        ) {
            Ok(exists) => exists,
            Err(err) => return QueueActionOutcome::DbError(err.to_string()),
        };
        if already_pending {
            return QueueActionOutcome::AlreadyPending;
        }
    }
    if let Some(cap) = source_cap {
        let source_count = match tx.query_row(
            "SELECT COUNT(*) FROM pending_actions WHERE COALESCE(status, 'pending') = 'pending' AND source = ?1",
            params![source],
            |row| row.get::<_, i64>(0),
        ) {
            Ok(count) => count,
            Err(err) => return QueueActionOutcome::DbError(err.to_string()),
        };
        if source_count >= cap {
            return QueueActionOutcome::CapacityReached {
                pending_count: source_count,
                limit: cap,
            };
        }
    }
    let pending_count = match count_pending_actions_with_connection(&tx) {
        Ok(count) => count,
        Err(err) => return QueueActionOutcome::DbError(err.to_string()),
    };
    if pending_count >= MAX_PENDING_ACTIONS {
        return QueueActionOutcome::CapacityReached {
            pending_count,
            limit: MAX_PENDING_ACTIONS,
        };
    }
    let inserted = match tx.execute(
        "INSERT INTO pending_actions (classification, source, action, reason, status) VALUES (?1, ?2, ?3, ?4, 'pending')",
        params![classification, source, action, reason],
    ) {
        Ok(rows) => rows,
        Err(err) => return QueueActionOutcome::DbError(err.to_string()),
    };
    let action_id = tx.last_insert_rowid();
    if inserted != 1 || action_id <= 0 {
        return QueueActionOutcome::DbError(format!(
            "pending_actions insert did not yield a positive row id (rows={inserted}, id={action_id})"
        ));
    }
    if let Err(err) = tx.commit() {
        return QueueActionOutcome::DbError(err.to_string());
    }
    QueueActionOutcome::Queued { action_id }
}

pub fn mark_action_executed(action_id: i64, execution_log: &str) {
    if let Ok(conn) = get_conn() {
        let now = Utc::now().to_rfc3339();
        let _ = conn.execute(
            "UPDATE pending_actions SET status = 'executed', resolved_at = ?1, execution_log = ?2 WHERE id = ?3 AND status = 'approved'",
            params![now, execution_log, action_id],
        );
    }
}

pub fn mark_action_failed(action_id: i64, execution_log: &str) {
    if let Ok(conn) = get_conn() {
        let now = Utc::now().to_rfc3339();
        let _ = conn.execute(
            "UPDATE pending_actions SET status = 'failed', resolved_at = ?1, execution_log = ?2 WHERE id = ?3 AND status = 'approved'",
            params![now, execution_log, action_id],
        );
    }
}

pub fn mark_action_queued(
    action_id: i64,
    job_unit: &str,
    execution_log: &str,
) -> anyhow::Result<PendingAction> {
    let conn = get_conn()?;
    mark_action_queued_with_connection(&conn, action_id, job_unit, execution_log)
}

pub(crate) fn mark_action_queued_with_connection(
    conn: &Connection,
    action_id: i64,
    job_unit: &str,
    execution_log: &str,
) -> anyhow::Result<PendingAction> {
    let unit = job_unit.trim();
    anyhow::ensure!(!unit.is_empty(), "job_unit is required to queue an action");
    let changed = conn.execute(
        "UPDATE pending_actions SET status = 'queued', job_unit = ?1, execution_log = ?2 WHERE id = ?3 AND status = 'approved'",
        params![unit, execution_log, action_id],
    )?;
    if changed == 0 {
        anyhow::bail!("Action not found or not awaiting deferred queue persistence");
    }
    get_pending_action_by_id_with_connection(conn, action_id)?
        .ok_or_else(|| anyhow::anyhow!("Action disappeared after queueing"))
}

pub fn mark_action_unavailable(
    action_id: i64,
    job_unit: Option<&str>,
    execution_log: &str,
) -> anyhow::Result<Option<PendingAction>> {
    let conn = get_conn()?;
    mark_action_unavailable_with_connection(&conn, action_id, job_unit, execution_log)
}

fn mark_action_unavailable_with_connection(
    conn: &Connection,
    action_id: i64,
    job_unit: Option<&str>,
    execution_log: &str,
) -> anyhow::Result<Option<PendingAction>> {
    let now = Utc::now().to_rfc3339();
    let normalized_unit = job_unit.map(str::trim).filter(|u| !u.is_empty());
    if let Some(unit) = normalized_unit {
        conn.execute(
            "UPDATE pending_actions SET status = 'unavailable', resolved_at = ?1, execution_log = ?2, job_unit = COALESCE(NULLIF(TRIM(COALESCE(job_unit, '')), ''), ?3) \
             WHERE id = ?4 AND status IN ('approved', 'queued') AND COALESCE(TRIM(job_unit), '') IN ('', ?3)",
            params![now, execution_log, unit, action_id],
        )?;
    } else {
        conn.execute(
            "UPDATE pending_actions SET status = 'unavailable', resolved_at = ?1, execution_log = ?2 \
             WHERE id = ?3 AND status IN ('approved', 'queued')",
            params![now, execution_log, action_id],
        )?;
    }
    get_pending_action_by_id_with_connection(conn, action_id)
}

pub fn finalize_queued_action_by_id(
    action_id: i64,
    expected_job_unit: &str,
    final_status: &str,
    execution_log: &str,
) -> anyhow::Result<Option<PendingAction>> {
    let conn = get_conn()?;
    finalize_queued_action_by_id_with_connection(
        &conn,
        action_id,
        expected_job_unit,
        final_status,
        execution_log,
    )
}

pub(crate) fn finalize_queued_action_by_id_with_connection(
    conn: &Connection,
    action_id: i64,
    expected_job_unit: &str,
    final_status: &str,
    execution_log: &str,
) -> anyhow::Result<Option<PendingAction>> {
    anyhow::ensure!(
        matches!(final_status, "executed" | "failed" | "unavailable"),
        "Invalid final action status"
    );
    let unit = expected_job_unit.trim();
    anyhow::ensure!(!unit.is_empty(), "expected_job_unit is required");
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE pending_actions SET status = ?1, resolved_at = ?2, execution_log = ?3 \
         WHERE id = ?4 AND status IN ('approved', 'queued') AND job_unit = ?5",
        params![final_status, now, execution_log, action_id, unit],
    )?;
    get_pending_action_by_id_with_connection(conn, action_id)
}

pub fn finalize_queued_action_by_job_unit(
    job_unit: &str,
    final_status: &str,
    execution_log: &str,
) -> anyhow::Result<usize> {
    let conn = get_conn()?;
    finalize_queued_action_by_job_unit_with_connection(&conn, job_unit, final_status, execution_log)
}

pub(crate) fn finalize_queued_action_by_job_unit_with_connection(
    conn: &Connection,
    job_unit: &str,
    final_status: &str,
    execution_log: &str,
) -> anyhow::Result<usize> {
    anyhow::ensure!(
        matches!(final_status, "executed" | "failed" | "unavailable"),
        "Invalid final action status"
    );
    let unit = job_unit.trim();
    anyhow::ensure!(!unit.is_empty(), "job_unit is required");
    let now = Utc::now().to_rfc3339();
    let changed = conn.execute(
        "UPDATE pending_actions SET status = ?1, resolved_at = ?2, execution_log = ?3 \
         WHERE job_unit = ?4 AND status IN ('approved', 'queued')",
        params![final_status, now, execution_log, unit],
    );
    match changed {
        Err(error) if lacks_job_unit(&error) => Ok(0),
        changed => Ok(changed?),
    }
}

pub fn list_queued_actions_with_receipts(limit: i64) -> anyhow::Result<Vec<PendingAction>> {
    let conn = get_read_conn()?;
    list_queued_actions_with_receipts_with_connection(&conn, limit)
}

pub(crate) fn list_queued_actions_with_receipts_with_connection(
    conn: &Connection,
    limit: i64,
) -> anyhow::Result<Vec<PendingAction>> {
    const QUEUED: PendingActionSelect = select_pending_actions!(
        "WHERE status = 'queued' AND NULLIF(TRIM(COALESCE(job_unit, '')), '') IS NOT NULL \
         ORDER BY created_at DESC, id DESC LIMIT ?1"
    );
    let limit = limit.clamp(1, 100);
    let mut stmt = match QUEUED.prepare(conn) {
        Err(error) if lacks_job_unit(&error) => return Ok(Vec::new()),
        prepared => prepared?,
    };
    let rows = stmt.query_map(params![limit], map_pending_action_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn list_pending_actions(mut limit: i64, offset: i64) -> anyhow::Result<Vec<PendingAction>> {
    if limit <= 0 {
        limit = 50;
    } else if limit > 500 {
        limit = 500;
    }
    const LIST: PendingActionSelect =
        select_pending_actions!("ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2");
    let conn = get_read_conn()?;
    let mut stmt = LIST.prepare(&conn)?;
    let rows = stmt.query_map(params![limit, offset.max(0)], map_pending_action_row)?;
    let mut actions = Vec::new();
    for r in rows {
        actions.push(r?);
    }
    Ok(actions)
}

pub fn query_pending_actions(
    status_filter: &str,
    limit: i64,
    offset: i64,
) -> anyhow::Result<(Vec<PendingAction>, i64)> {
    let conn = get_read_conn()?;
    query_pending_actions_with_connection(&conn, status_filter, limit, offset)
}

/// The count and page queries behind one status filter, or `None` for an unknown
/// filter. A filter on a single status binds it as the first parameter.
fn queries_for_status(status_filter: &str) -> Option<(&'static str, PendingActionSelect)> {
    macro_rules! filtered {
        ($filter:literal) => {
            filtered!($filter, $filter)
        };
        ($count_filter:literal, $page_filter:literal) => {
            (
                concat!("SELECT COUNT(*) FROM pending_actions ", $count_filter),
                select_pending_actions!(
                    $page_filter,
                    " ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?"
                ),
            )
        };
    }
    Some(match status_filter {
        "all" | "" => filtered!(""),
        // Most rows match, so the page walks the date index and stops at the limit. The `+`
        // keeps SQLite from collecting and sorting every match through the status index.
        "approved_history" => filtered!(
            "WHERE COALESCE(status, 'pending') IN ('approved', 'queued', 'executed', 'failed', 'unavailable')",
            "WHERE +COALESCE(status, 'pending') IN ('approved', 'queued', 'executed', 'failed', 'unavailable')"
        ),
        "pending" | "approved" | "queued" | "rejected" | "executed" | "failed" | "unavailable" => {
            filtered!("WHERE COALESCE(status, 'pending') = ?")
        }
        _ => return None,
    })
}

pub(crate) fn query_pending_actions_with_connection(
    conn: &Connection,
    status_filter: &str,
    limit: i64,
    offset: i64,
) -> anyhow::Result<(Vec<PendingAction>, i64)> {
    let limit = if limit <= 0 { 50 } else { limit.clamp(1, 500) };
    let offset = offset.max(0);
    let Some((count_sql, page)) = queries_for_status(status_filter) else {
        anyhow::bail!("Invalid status filter");
    };
    let mut bindings = Vec::<rusqlite::types::Value>::new();
    if !matches!(status_filter, "all" | "" | "approved_history") {
        bindings.push(status_filter.to_owned().into());
    }
    let total = conn
        .prepare_cached(count_sql)?
        .query_row(rusqlite::params_from_iter(bindings.iter()), |row| {
            row.get::<_, i64>(0)
        })?;
    bindings.push(limit.into());
    bindings.push(offset.into());
    let mut stmt = page.prepare(conn)?;
    let rows = stmt.query_map(
        rusqlite::params_from_iter(bindings.iter()),
        map_pending_action_row,
    )?;
    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

pub fn get_pending_action_by_id(action_id: i64) -> anyhow::Result<Option<PendingAction>> {
    let conn = get_read_conn()?;
    get_pending_action_by_id_with_connection(&conn, action_id)
}

pub(crate) fn get_pending_action_by_id_with_connection(
    conn: &Connection,
    action_id: i64,
) -> anyhow::Result<Option<PendingAction>> {
    const BY_ID: PendingActionSelect = select_pending_actions!("WHERE id = ?1");
    let mut stmt = BY_ID.prepare(conn)?;
    let res = stmt.query_row(params![action_id], map_pending_action_row);
    match res {
        Ok(action) => Ok(Some(action)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn resolve_action(
    action_id: i64,
    new_status: &str,
    resolved_by: &str,
) -> anyhow::Result<PendingAction> {
    let conn = get_conn()?;
    let now = Utc::now().to_rfc3339();
    let changed = conn.execute(
        "UPDATE pending_actions SET status = ?1, resolved_at = ?2, resolved_by = ?3 WHERE id = ?4 AND status = 'pending'",
        params![new_status, now, resolved_by, action_id],
    )?;
    if changed == 0 {
        anyhow::bail!("Action not found or already resolved");
    }
    announce_pending_actions(&conn);
    get_pending_action_by_id_with_connection(&conn, action_id)?
        .ok_or_else(|| anyhow::anyhow!("Action disappeared after resolve"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{ensure_hot_query_indexes, ensure_pending_actions_schema_invariants};

    const LEGACY_TABLE: &str = "CREATE TABLE pending_actions (
        id INTEGER PRIMARY KEY, classification TEXT, source TEXT, action TEXT, reason TEXT,
        status TEXT, created_at TEXT, resolved_at TEXT, resolved_by TEXT, execution_log TEXT);
        INSERT INTO pending_actions (id, source, action, status, created_at) VALUES
            (1, 'FlowAI', 'a', NULL, '2026-01-01'), (2, 'FlowAI', 'b', 'queued', '2026-01-02'),
            (3, 'af-heal', 'c', 'pending', '2026-01-02');";

    fn ids(actions: &[PendingAction]) -> Vec<i64> {
        actions.iter().map(|action| action.id).collect()
    }

    #[test]
    fn a_table_without_job_unit_is_still_readable_and_upgrades_in_place() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LEGACY_TABLE).unwrap();

        let (actions, total) = query_pending_actions_with_connection(&conn, "all", 50, 0).unwrap();
        assert_eq!((ids(&actions), total), (vec![3, 2, 1], 3));
        assert!(actions.iter().all(|action| action.job_unit.is_none()));
        let (pending, total) =
            query_pending_actions_with_connection(&conn, "pending", 50, 0).unwrap();
        assert_eq!((ids(&pending), total), (vec![3, 1], 2));
        assert_eq!(count_pending_actions_with_connection(&conn).unwrap(), 2);
        let queued = get_pending_action_by_id_with_connection(&conn, 2).unwrap();
        assert_eq!(queued.unwrap().status, "queued");
        assert_eq!(
            list_queued_actions_with_receipts_with_connection(&conn, 10).unwrap(),
            []
        );
        let finalized =
            finalize_queued_action_by_job_unit_with_connection(&conn, "x.service", "failed", "");
        assert_eq!(finalized.unwrap(), 0);

        // The statements cached above must not hide the column once it exists.
        ensure_pending_actions_schema_invariants(&conn).unwrap();
        ensure_hot_query_indexes(&conn);
        conn.execute("UPDATE pending_actions SET job_unit = 'x.service'", [])
            .unwrap();
        let queued = list_queued_actions_with_receipts_with_connection(&conn, 10).unwrap();
        assert_eq!(ids(&queued), [2]);
        assert_eq!(queued[0].job_unit.as_deref(), Some("x.service"));
        let (actions, _) = query_pending_actions_with_connection(&conn, "all", 50, 0).unwrap();
        assert_eq!(ids(&actions), [3, 2, 1]);
        assert!(actions.iter().all(|action| action.job_unit.is_some()));
    }

    #[test]
    fn a_missing_table_is_an_error_only_where_rows_were_asked_for() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(query_pending_actions_with_connection(&conn, "all", 50, 0).is_err());
        assert!(get_pending_action_by_id_with_connection(&conn, 1).is_err());
        assert!(count_pending_actions_with_connection(&conn).is_err());
        assert_eq!(
            list_queued_actions_with_receipts_with_connection(&conn, 10).unwrap(),
            []
        );
        let error = query_pending_actions_with_connection(&conn, "nonsense", 50, 0).unwrap_err();
        assert_eq!(error.to_string(), "Invalid status filter");
    }

    fn plan(conn: &Connection, sql: &str) -> String {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let bindings = vec!["1"; stmt.parameter_count()];
        stmt.query_map(rusqlite::params_from_iter(bindings), |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join(" | ")
    }

    #[test]
    fn approval_queries_are_answered_from_indexes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(LEGACY_TABLE).unwrap();
        ensure_pending_actions_schema_invariants(&conn).unwrap();
        ensure_hot_query_indexes(&conn);
        for (filter, index) in [
            ("all", "idx_pending_actions_created_id"),
            ("approved_history", "idx_pending_actions_created_id"),
            ("pending", "idx_pending_actions_coalesce_status_created_id"),
            ("queued", "idx_pending_actions_coalesce_status_created_id"),
        ] {
            let (_, page) = queries_for_status(filter).unwrap();
            let plan = plan(&conn, page.current);
            assert!(plan.contains(index), "{filter}: {plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{filter}: {plan}");
        }
        for (sql, index) in [
            (
                queries_for_status("pending").unwrap().0,
                "SEARCH pending_actions USING COVERING INDEX idx_pending_actions_coalesce_status",
            ),
            (
                "SELECT 1 FROM pending_actions WHERE COALESCE(status, 'pending') = 'pending'
                  AND source = ?1 AND action = ?2",
                "idx_pending_actions_coalesce_status_source_action (<expr>=? AND source=? AND action=?)",
            ),
        ] {
            let plan = plan(&conn, sql);
            assert!(plan.contains(index), "{sql}: {plan}");
        }
    }
}
