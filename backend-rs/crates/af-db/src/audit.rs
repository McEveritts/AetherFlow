use rusqlite::{params, Connection, ToSql};
use serde::{Deserialize, Serialize};

use crate::pool::{get_conn, get_read_conn};

// ─────────────────────────────────────────────────────────────────────────────
// Admin Audit Trail
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AuditEntry {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub detail: String,
    pub ip_address: String,
    pub user_agent: String,
    pub created_at: String,
}

#[allow(clippy::too_many_arguments)]
pub fn record_audit(
    user_id: i64,
    username: &str,
    action: &str,
    target_type: &str,
    target_id: &str,
    detail: &str,
    ip_address: &str,
    user_agent: &str,
) {
    let result = get_conn().and_then(|conn| {
        conn.execute(
            "INSERT INTO admin_audit_log (user_id, username, action, target_type, target_id, detail, ip_address, user_agent) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                user_id,
                username,
                action,
                target_type,
                target_id,
                detail,
                ip_address,
                user_agent
            ],
        )
        .map_err(Into::into)
    });
    if let Err(error) = result {
        tracing::error!(%error, "Could not persist administrator audit entry");
    }
}

pub fn query_audit_log(
    mut limit: i64,
    offset: i64,
    action: &str,
    username: &str,
) -> anyhow::Result<(Vec<AuditEntry>, i64)> {
    if limit <= 0 || limit > 200 {
        limit = 50;
    }
    let conn = get_read_conn()?;
    query_audit_log_with_connection(&conn, limit, offset.max(0), action, username)
}

/// The count and page statements for one combination of filters.
macro_rules! audit_queries {
    ($($filter:literal)?) => {
        (
            concat!("SELECT COUNT(*) FROM admin_audit_log" $(, $filter)?),
            concat!(
                "SELECT id, user_id, username, action, target_type, target_id, detail, ip_address, \
                 user_agent, COALESCE(CAST(created_at AS TEXT), '') FROM admin_audit_log"
                $(, $filter)?,
                " ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?"
            ),
        )
    };
}

pub(crate) fn audit_queries_for(action: &str, username: &str) -> (&'static str, &'static str) {
    match (action.is_empty(), username.is_empty()) {
        (true, true) => audit_queries!(),
        (false, true) => audit_queries!(" WHERE action = ?"),
        (true, false) => audit_queries!(" WHERE username = ?"),
        (false, false) => audit_queries!(" WHERE action = ? AND username = ?"),
    }
}

pub(crate) fn query_audit_log_with_connection(
    conn: &Connection,
    limit: i64,
    offset: i64,
    action: &str,
    username: &str,
) -> anyhow::Result<(Vec<AuditEntry>, i64)> {
    let mut bindings: Vec<&dyn ToSql> = Vec::with_capacity(4);
    let (count_sql, page_sql) = audit_queries_for(action, username);
    if !action.is_empty() {
        bindings.push(&action);
    }
    if !username.is_empty() {
        bindings.push(&username);
    }
    let total: i64 = conn
        .prepare_cached(count_sql)?
        .query_row(bindings.as_slice(), |r| r.get(0))?;
    bindings.push(&limit);
    bindings.push(&offset);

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
        })
    };

    let entries = conn
        .prepare_cached(page_sql)?
        .query_map(bindings.as_slice(), map_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((entries, total))
}

pub fn list_audit_entries(
    limit: i64,
    offset: i64,
    action: &str,
    username: &str,
) -> anyhow::Result<(Vec<AuditEntry>, i64)> {
    query_audit_log(limit, offset, action, username)
}
