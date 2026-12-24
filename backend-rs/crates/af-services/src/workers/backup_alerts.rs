//! Tells administrators when scheduled backups stop working, and when they work again.
//!
//! The scheduler makes a pass every 30 minutes, so a broken backup fails many times in a row.
//! Only the first failure is reported. `settings.smart_backup_alerted_at` remembers that, also
//! across a restart. A report is a database row, so one that cannot be stored because the
//! database is down is kept in memory and stored by a later pass.

use super::*;
use chrono::DateTime;

/// What one pass of the scheduler did.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BackupPass {
    /// Scheduled backups are switched off.
    Off,
    NotDue,
    Completed,
    Failed(String),
}

/// When the next backup is due, as last read from or written to the database.
static NEXT_DUE: Lazy<Mutex<Option<DateTime<Utc>>>> = Lazy::new(|| Mutex::new(None));

pub(super) fn remember_next_due(due: Option<DateTime<Utc>>) {
    if let Ok(mut next_due) = NEXT_DUE.lock() {
        *next_due = due;
    }
}

/// The database did not answer. That is a failed backup only if one was due: a busy database at
/// another time of day delays nothing.
pub(super) fn schedule_unreadable(error: &dyn std::fmt::Display) -> BackupPass {
    let due = NEXT_DUE.lock().ok().and_then(|due| *due);
    if due.is_some_and(|due| due <= Utc::now()) {
        tracing::error!(%error, "smart backup: a backup is due but the database is unavailable");
        BackupPass::Failed("the database was unavailable".to_string())
    } else {
        tracing::warn!(%error, "smart backup: could not read the backup schedule");
        BackupPass::NotDue
    }
}

/// Runs one pass and reports its outcome. Takes and returns the failure that could not be stored
/// yet, if there is one.
pub(super) async fn run_pass(
    check: impl FnOnce() -> BackupPass + Send + 'static,
    unreported: Option<String>,
) -> Option<String> {
    let pass = tokio::task::spawn_blocking(check)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "smart backup: the backup job crashed");
            BackupPass::Failed("the backup job crashed; the server log has the details".to_string())
        });
    let failure = match &pass {
        BackupPass::Off => None,
        BackupPass::NotDue if unreported.is_none() => return None,
        BackupPass::NotDue | BackupPass::Completed => unreported,
        BackupPass::Failed(reason) => unreported.or_else(|| Some(reason.clone())),
    };
    let to_store = failure.clone();
    let stored = tokio::task::spawn_blocking(move || store_report(&pass, to_store.as_deref()))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|stored| stored);
    match stored {
        Ok(()) => None,
        Err(error) => {
            tracing::warn!(%error, "smart backup: could not store a report for administrators");
            failure
        }
    }
}

/// Stores the notifications and the marker together, so that none is lost or sent twice.
fn store_report(pass: &BackupPass, failure: Option<&str>) -> anyhow::Result<()> {
    let conn = af_db::get_conn()?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
    let was_alerted: bool = tx.query_row(
        "SELECT COALESCE(smart_backup_alerted_at, '') != '' FROM settings WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let mut alerted = was_alerted;
    if let (Some(reason), false) = (failure, alerted) {
        insert_admin_notifications(
            &tx,
            "error",
            "Scheduled backup failed",
            &format!(
                "The scheduled backup did not finish: {reason}. AetherFlow keeps trying and will tell you when backups work again."
            ),
        )?;
        alerted = true;
    }
    if alerted && *pass == BackupPass::Completed {
        insert_admin_notifications(
            &tx,
            "success",
            "Scheduled backups are working again",
            "The latest scheduled backup finished successfully.",
        )?;
    }
    if matches!(pass, BackupPass::Completed | BackupPass::Off) {
        alerted = false;
    }
    if alerted != was_alerted {
        tx.execute(
            "UPDATE settings SET smart_backup_alerted_at = CASE WHEN ?1 THEN CURRENT_TIMESTAMP ELSE '' END WHERE id = 1",
            [alerted],
        )?;
    }
    tx.commit()?;
    Ok(())
}
