//! Hourly network usage per app, measured from systemd IP accounting.
use rusqlite::{params, Connection, OptionalExtension};

pub(crate) const APP_NETWORK_USAGE_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS app_network_usage (
        hour_start INTEGER NOT NULL,
        app_id     TEXT NOT NULL,
        rx_bytes   INTEGER NOT NULL DEFAULT 0,
        tx_bytes   INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (hour_start, app_id)
    ) WITHOUT ROWID;
";

pub const PRUNE_APP_NETWORK_USAGE_SQL: &str =
    "DELETE FROM app_network_usage WHERE hour_start < unixepoch('now', '-90 days')";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppNetworkUsage {
    pub app_id: String,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
}

/// Adds measured traffic to the hour that contains `at` (Unix seconds).
pub fn add_app_network_usage(
    conn: &mut Connection,
    at: i64,
    usage: &[AppNetworkUsage],
) -> rusqlite::Result<()> {
    let hour_start = at - at.rem_euclid(3600);
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO app_network_usage (hour_start, app_id, rx_bytes, tx_bytes)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(hour_start, app_id) DO UPDATE SET
                 rx_bytes = rx_bytes + excluded.rx_bytes,
                 tx_bytes = tx_bytes + excluded.tx_bytes",
        )?;
        for app in usage {
            stmt.execute(params![hour_start, app.app_id, app.rx_bytes, app.tx_bytes])?;
        }
    }
    tx.commit()
}

/// Totals per app since `start` (Unix seconds), busiest first.
pub fn app_network_usage_since(
    conn: &Connection,
    start: i64,
) -> rusqlite::Result<Vec<AppNetworkUsage>> {
    let mut stmt = conn.prepare_cached(
        "SELECT app_id, SUM(rx_bytes), SUM(tx_bytes) FROM app_network_usage
          WHERE hour_start >= ?1 GROUP BY app_id
          ORDER BY SUM(rx_bytes) + SUM(tx_bytes) DESC, app_id",
    )?;
    let rows = stmt.query_map([start], |row| {
        Ok(AppNetworkUsage {
            app_id: row.get(0)?,
            rx_bytes: row.get(1)?,
            tx_bytes: row.get(2)?,
        })
    })?;
    rows.collect()
}

/// First hour since `start` with a measurement.
pub fn app_network_usage_first_hour(
    conn: &Connection,
    start: i64,
) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached("SELECT MIN(hour_start) FROM app_network_usage WHERE hour_start >= ?1")?
        .query_row([start], |row| row.get(0))
        .optional()
        .map(Option::flatten)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(app_id: &str, rx_bytes: i64, tx_bytes: i64) -> AppNetworkUsage {
        AppNetworkUsage {
            app_id: app_id.to_string(),
            rx_bytes,
            tx_bytes,
        }
    }

    #[test]
    fn samples_accumulate_per_hour_and_rank_by_total_traffic() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(APP_NETWORK_USAGE_SCHEMA).unwrap();
        add_app_network_usage(&mut db, 7_260, &[usage("jellyfin", 1, 50)]).unwrap();
        add_app_network_usage(&mut db, 7_320, &[usage("jellyfin", 2, 50)]).unwrap();
        add_app_network_usage(&mut db, 10_900, &[usage("qbittorrent", 900, 100)]).unwrap();

        let hours: i64 = db
            .query_row("SELECT COUNT(*) FROM app_network_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hours, 2);
        assert_eq!(
            app_network_usage_since(&db, 0).unwrap(),
            [usage("qbittorrent", 900, 100), usage("jellyfin", 3, 100)]
        );
        assert_eq!(app_network_usage_first_hour(&db, 0).unwrap(), Some(7_200));
        assert_eq!(app_network_usage_first_hour(&db, 99_999).unwrap(), None);
    }

    #[test]
    fn usage_queries_only_read_the_requested_hours() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(APP_NETWORK_USAGE_SCHEMA).unwrap();
        for sql in [
            "SELECT app_id, SUM(rx_bytes) FROM app_network_usage WHERE hour_start >= ?1 GROUP BY app_id",
            "SELECT MIN(hour_start) FROM app_network_usage WHERE hour_start >= ?1",
        ] {
            let plan: String = db
                .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [0], |r| r.get(3))
                .unwrap();
            assert!(
                plan.contains("SEARCH app_network_usage USING PRIMARY KEY (hour_start>?)"),
                "{plan}"
            );
        }
    }
}
