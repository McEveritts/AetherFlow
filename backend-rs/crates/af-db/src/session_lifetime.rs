//! How long a sign-in lasts: until [`SESSION_IDLE_LIMIT`] after the person last
//! used AetherFlow, and never past [`SESSION_ABSOLUTE_LIFETIME`] after they
//! signed in.
//!
//! `active_sessions.last_active` holds the last use and `expires_at` the
//! resulting deadline, so every check that reads the row enforces both limits.
//! Only signing in and [`record_session_use`] move the last use. A token
//! refresh copies it to the next token unchanged.
use rusqlite::{params, Connection, OptionalExtension};
use std::time::Duration;

pub const ACCESS_TOKEN_LIFETIME: i64 = 900;
pub const SESSION_IDLE_LIMIT: i64 = 7 * 86_400;
pub const SESSION_ABSOLUTE_LIFETIME: i64 = 30 * 86_400;
const CLOCK_SKEW: i64 = 60;

/// Shortest time a rotated or signed-out token is remembered. A refresh accepts
/// a token until [`SESSION_IDLE_LIMIT`] after it expired. Forgetting it sooner
/// would let a stolen copy be replayed without ending the session it came from.
pub const REVOCATION_TTL: Duration =
    Duration::from_secs((ACCESS_TOKEN_LIFETIME + SESSION_IDLE_LIMIT + CLOCK_SKEW) as u64);

/// The moment a session ends if it is not used again.
pub fn session_deadline(last_used: i64, signed_in: i64) -> i64 {
    last_used
        .saturating_add(SESSION_IDLE_LIMIT)
        .min(signed_in.saturating_add(SESSION_ABSOLUTE_LIFETIME))
}

/// When the session behind `jti` was last used. A missing, unreadable or future
/// time counts as no use since signing in, so it never extends the session.
pub fn session_last_used(
    conn: &Connection,
    jti: &str,
    signed_in: i64,
    now: i64,
) -> rusqlite::Result<i64> {
    let stored: Option<i64> = conn
        .query_row(
            "SELECT unixepoch(last_active) FROM active_sessions WHERE jti = ?1",
            params![jti],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(stored
        .filter(|used| (signed_in..=now + CLOCK_SKEW).contains(used))
        .unwrap_or(signed_in))
}

/// Records that the person is using the session now. The last use only ever
/// moves forward. Returns `false`, and changes nothing, when the session has
/// already ended.
pub fn record_session_use(
    conn: &Connection,
    jti: &str,
    user_id: i64,
    signed_in: i64,
    now: i64,
) -> rusqlite::Result<bool> {
    let last_used = session_last_used(conn, jti, signed_in, now)?.max(now);
    let updated = conn.execute(
        "UPDATE active_sessions SET last_active = datetime(?4, 'unixepoch'), \
         expires_at = strftime('%Y-%m-%dT%H:%M:%SZ', ?5, 'unixepoch') \
         WHERE jti = ?1 AND user_id = ?2 AND unixepoch(expires_at, 'auto') > ?3",
        params![
            jti,
            user_id,
            now,
            last_used,
            session_deadline(last_used, signed_in)
        ],
    )?;
    Ok(updated == 1)
}
