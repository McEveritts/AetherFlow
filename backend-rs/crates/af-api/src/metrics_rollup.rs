//! Calendar-day transfer totals and bounded capacity trend data.
use rusqlite::{params, Connection};
use serde_json::{json, Value};

// Collapse simultaneous measurements before taking differences. A corrupt or
// conflicting measurement breaks the interval on either side of it. So does a
// change of counter source: totals over different interfaces are not comparable,
// and a lower total after the change would look like a counter reset.
const COUNTERS: &str = r#"
WITH observations AS (
    SELECT unixepoch(timestamp, 'subsec') AS t,
           MIN(net_rx_bytes) AS rx, MIN(net_tx_bytes) AS tx,
           MIN(COALESCE(net_counter_source, '')) AS source,
           AVG(cpu_avg) AS cpu, AVG(mem_used_gb) AS mem, AVG(mem_total_gb) AS ram,
           AVG(disk_read_bps) AS disk_read, AVG(disk_write_bps) AS disk_write,
           COUNT(*) AS n,
           SUM(CASE WHEN typeof(net_rx_bytes) != 'integer' OR net_rx_bytes < 0
                      OR typeof(net_tx_bytes) != 'integer' OR net_tx_bytes < 0 THEN 1 ELSE 0 END) AS invalid,
           MIN(net_rx_bytes) != MAX(net_rx_bytes) OR MIN(net_tx_bytes) != MAX(net_tx_bytes)
               OR COUNT(DISTINCT COALESCE(net_counter_source, '')) > 1 AS conflict
      FROM metrics_history
     WHERE timestamp >= date(?1, 'unixepoch', '-1 day')
       AND unixepoch(timestamp, 'subsec') BETWEEN ?1 AND ?2 GROUP BY t
), samples AS (
    SELECT *, CASE WHEN invalid=0 AND conflict=0 THEN rx END AS valid_rx,
              CASE WHEN invalid=0 AND conflict=0 THEN tx END AS valid_tx
      FROM observations
), intervals AS (
    SELECT *, CASE WHEN LAG(source) OVER w = source THEN LAG(valid_rx) OVER w END AS prev_rx,
              CASE WHEN LAG(source) OVER w = source THEN LAG(valid_tx) OVER w END AS prev_tx,
              t - LAG(t) OVER w AS duration FROM samples WINDOW w AS (ORDER BY t)
), deltas AS (
    SELECT *, CASE WHEN prev_rx IS NULL THEN NULL WHEN valid_rx < prev_rx THEN valid_rx
                   ELSE valid_rx - prev_rx END AS received,
              CASE WHEN prev_tx IS NULL THEN NULL WHEN valid_tx < prev_tx THEN valid_tx
                   ELSE valid_tx - prev_tx END AS sent FROM intervals
)
"#;

pub(super) fn daily_transfer(conn: &Connection, start: i64, end: i64) -> rusqlite::Result<Value> {
    let sql = format!(
        "{COUNTERS}
        SELECT date(t, 'unixepoch'), SUM(1.0 * received), SUM(1.0 * sent), COUNT(valid_rx),
               SUM(CASE WHEN invalid=0 AND conflict=0 THEN n-1 ELSE 0 END),
               SUM(CASE WHEN invalid=0 AND conflict THEN 1 ELSE 0 END),
               SUM(invalid), SUM(COALESCE(valid_rx < prev_rx,0) + COALESCE(valid_tx < prev_tx,0)),
               SUM(source = '')
        FROM deltas GROUP BY 1 ORDER BY 1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![start, end])?;
    let (mut duplicates, mut conflicts, mut invalid, mut resets) = (0i64, 0i64, 0i64, 0i64);
    let mut days = Vec::new();
    // Last day with samples that also counted tunnels, bridges and veth pairs.
    let mut overcounted_through: Option<String> = None;
    while let Some(row) = rows.next()? {
        if row.get::<_, i64>(8)? > 0 {
            overcounted_through = Some(row.get(0)?);
        }
        if row.get::<_, i64>(3)? > 0 {
            days.push(json!({"date":row.get::<_,String>(0)?, "downloaded_bytes":row.get::<_,Option<f64>>(1)?,
                "uploaded_bytes":row.get::<_,Option<f64>>(2)?}));
        }
        duplicates += row.get::<_, i64>(4)?;
        conflicts += row.get::<_, i64>(5)?;
        invalid += row.get::<_, i64>(6)?;
        resets += row.get::<_, i64>(7)?;
    }
    Ok(
        json!({"days":days,"duplicate_samples":duplicates,"conflicting_samples":conflicts,
        "invalid_samples":invalid,"counter_resets":resets,
        "overcounted_through":overcounted_through}),
    )
}

/// Host throughput in bytes per second, from samples of the current counters.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Throughput {
    pub(crate) peak_rx: f64,
    pub(crate) peak_tx: f64,
    pub(crate) latest_rx: f64,
    pub(crate) latest_tx: f64,
}

/// Peak and latest rates between `start` and `end`. `None` without a usable
/// interval. Long gaps are skipped because their average hides the peak.
pub(crate) fn throughput(
    conn: &Connection,
    start: i64,
    end: i64,
) -> rusqlite::Result<Option<Throughput>> {
    let sql = format!(
        "{COUNTERS}, rates AS (
            SELECT t, received / duration AS rx, sent / duration AS tx FROM deltas
             WHERE source != '' AND received IS NOT NULL AND sent IS NOT NULL
               AND duration BETWEEN 30 AND 300
        )
        SELECT MAX(rx), MAX(tx),
               (SELECT rx FROM rates ORDER BY t DESC LIMIT 1),
               (SELECT tx FROM rates ORDER BY t DESC LIMIT 1) FROM rates"
    );
    conn.query_row(&sql, params![start, end], |row| {
        let column = |index| row.get::<_, Option<f64>>(index);
        Ok(match (column(0)?, column(1)?, column(2)?, column(3)?) {
            (Some(peak_rx), Some(peak_tx), Some(latest_rx), Some(latest_tx)) => Some(Throughput {
                peak_rx,
                peak_tx,
                latest_rx,
                latest_tx,
            }),
            _ => None,
        })
    })
}

pub(super) fn capacity(conn: &Connection, start: i64, end: i64) -> rusqlite::Result<Value> {
    // Three-hour UTC buckets preserve calendar boundaries across the 30-day view.
    let sql = format!(
        "{COUNTERS}
        SELECT strftime('%Y-%m-%dT%H:%M:%fZ', MAX(t), 'unixepoch'),
               AVG(cpu), AVG(mem), AVG(ram), AVG(disk_read), AVG(disk_write),
               TOTAL(received) / SUM(CASE WHEN received IS NOT NULL THEN duration END),
               TOTAL(sent) / SUM(CASE WHEN sent IS NOT NULL THEN duration END)
          FROM deltas GROUP BY CAST(t / 10800 AS INTEGER) ORDER BY MAX(t)"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![start, end], |r| {
        Ok(json!({
            "timestamp":r.get::<_,String>(0)?, "cpu_avg":r.get::<_,Option<f64>>(1)?,
            "mem_used_gb":r.get::<_,Option<f64>>(2)?, "mem_total_gb":r.get::<_,Option<f64>>(3)?,
            "disk_read_bps":r.get::<_,Option<f64>>(4)?, "disk_write_bps":r.get::<_,Option<f64>>(5)?,
            "net_rx_bps":r.get::<_,Option<f64>>(6)?, "net_tx_bps":r.get::<_,Option<f64>>(7)?
        }))
    })?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn includes_history_before_latest_ten_thousand_and_preserves_missing_intervals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE metrics_history(timestamp TEXT,net_rx_bytes INTEGER,net_tx_bytes INTEGER,
            cpu_avg REAL,mem_used_gb REAL,mem_total_gb REAL,disk_read_bps REAL,disk_write_bps REAL,
            net_counter_source TEXT);
            INSERT INTO metrics_history VALUES ('2026-01-01 01:00:00',100,5,12,4,8,0,0,NULL);
            WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM seq WHERE i<10000)
            INSERT INTO metrics_history SELECT datetime('2026-01-03','+'||i||' seconds'), i, 5, 20, 6, 8, 1, 0, NULL FROM seq;
            INSERT INTO metrics_history SELECT * FROM metrics_history WHERE timestamp='2026-01-03 00:01:00';
            INSERT INTO metrics_history VALUES ('2026-01-06 01:00:00',10000,5,12,4,8,0,0,NULL);
            ").unwrap();
        let result = daily_transfer(&db, 1767225600, 1768003200).unwrap();
        assert_eq!(result["days"].as_array().unwrap().len(), 3);
        assert_eq!(result["days"][0]["downloaded_bytes"], Value::Null);
        assert_eq!(result["days"][1]["downloaded_bytes"], 10000.0);
        assert_eq!(result["days"][2]["downloaded_bytes"], 0.0);
        assert_eq!(result["duplicate_samples"], 1);
        assert_eq!(result["counter_resets"], 1);
        let trends = capacity(&db, 1767225600, 1768003200).unwrap();
        assert_eq!(trends[0]["cpu_avg"], 12.0);
        assert_eq!(trends[0]["net_rx_bps"], Value::Null);
    }

    #[test]
    fn a_new_counter_source_starts_a_new_interval_instead_of_counting_as_a_reset() {
        let db = Connection::open_in_memory().unwrap();
        // The first two rows also counted a tunnel. The last three count eth0 only.
        db.execute_batch(
            "CREATE TABLE metrics_history(timestamp TEXT,net_rx_bytes INTEGER,net_tx_bytes INTEGER,
            cpu_avg REAL,mem_used_gb REAL,mem_total_gb REAL,disk_read_bps REAL,disk_write_bps REAL,
            net_counter_source TEXT);
            INSERT INTO metrics_history VALUES ('2026-01-01 12:00:00',900000,2000000,0,0,0,0,0,NULL);
            INSERT INTO metrics_history VALUES ('2026-01-01 12:01:00',900600,2001200,0,0,0,0,0,NULL);
            INSERT INTO metrics_history VALUES ('2026-01-02 12:02:00',800000,1500000,0,0,0,0,0,'eth0');
            INSERT INTO metrics_history VALUES ('2026-01-02 12:03:00',806000,1512000,0,0,0,0,0,'eth0');
            INSERT INTO metrics_history VALUES ('2026-01-02 12:04:00',806600,1513200,0,0,0,0,0,'eth0');",
        )
        .unwrap();
        let (start, end) = (1767225600, 1767398400);
        let usage = daily_transfer(&db, start, end).unwrap();
        assert_eq!(usage["days"][0]["uploaded_bytes"], 1200.0);
        assert_eq!(usage["days"][1]["downloaded_bytes"], 6600.0);
        assert_eq!(usage["days"][1]["uploaded_bytes"], 13200.0);
        assert_eq!(usage["counter_resets"], 0);
        assert_eq!(usage["overcounted_through"], "2026-01-01");

        assert_eq!(
            throughput(&db, start, end).unwrap(),
            Some(Throughput {
                peak_rx: 100.0,
                peak_tx: 200.0,
                latest_rx: 10.0,
                latest_tx: 20.0,
            })
        );
        assert_eq!(throughput(&db, start, 1767268920).unwrap(), None);
    }
}
