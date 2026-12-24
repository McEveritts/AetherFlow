//! Calendar-day transfer totals and bounded capacity trend data.
//!
//! The samples are folded in one pass here instead of in SQL. Differences
//! between neighbouring samples need window functions there, and SQLite copies
//! the whole history through several temporary tables to evaluate them.
use af_models::{CapacitySample, TransferDay, TransferHistory};
use rusqlite::{params, types::ValueRef, Connection};

const SECONDS_PER_DAY: f64 = 86_400.0;
/// Three-hour UTC buckets preserve calendar boundaries across the 30-day view.
const CAPACITY_BUCKET_SECONDS: f64 = 10_800.0;
const GAUGES: usize = 5;

// `timestamp` is text in local time with an optional UTC offset, and only its
// parsed value can be compared with the window. SQLite accepts offsets below 15
// hours, so the text of a sample inside the window starts with a date at most
// one day outside of it. That bounds the index range on both sides. The empty
// blob sorts after all text and stands in for an end date past the year 9999.
macro_rules! samples_between {
    ($($extra_columns:literal)?) => {
        concat!(
            "SELECT unixepoch(timestamp, 'subsec'), net_rx_bytes, net_tx_bytes, net_counter_source",
            $($extra_columns,)?
            " FROM metrics_history
              WHERE timestamp >= date(?1, 'unixepoch', '-1 day')
                AND timestamp < COALESCE(date(?2, 'unixepoch', '+2 days'), x'')"
        )
    };
}
const COUNTER_SAMPLES: &str = samples_between!();
const CAPACITY_SAMPLES: &str = samples_between!(
    ", CAST(cpu_avg AS REAL), CAST(mem_used_gb AS REAL), CAST(mem_total_gb AS REAL),
       CAST(disk_read_bps AS REAL), CAST(disk_write_bps AS REAL)"
);

/// Received and sent bytes.
type Counters = (i64, i64);

struct Sample<const N: usize> {
    /// Unix time in seconds, with milliseconds.
    t: f64,
    /// `None` when the stored counters are not two whole non-negative numbers.
    counters: Option<Counters>,
    /// Index into [`History::sources`].
    source: usize,
    /// `NaN` stands for NULL. SQLite cannot store it as a number.
    gauges: [f64; N],
}

/// Samples in time order, and the names of their counter sources.
struct History<const N: usize> {
    samples: Vec<Sample<N>>,
    sources: Vec<Vec<u8>>,
}

/// All samples of one instant, compared with the instant before.
struct Observation<'a, const N: usize> {
    t: f64,
    samples: &'a [Sample<N>],
    /// The counters came from a release that also counted tunnels and bridges.
    unnamed_source: bool,
    invalid: usize,
    conflict: bool,
    counters: Option<Counters>,
    /// Counters of the instant before, when they are comparable with these.
    previous: Option<Counters>,
    duration: f64,
}

impl<const N: usize> Observation<'_, N> {
    /// Bytes moved since the instant before. A lower counter was reset to zero.
    fn moved(&self) -> Option<Counters> {
        let since = |now: i64, before: i64| if now < before { now } else { now - before };
        let ((rx, tx), (prev_rx, prev_tx)) = self.counters.zip(self.previous)?;
        Some((since(rx, prev_rx), since(tx, prev_tx)))
    }
}

impl<const N: usize> History<N> {
    fn read(conn: &Connection, sql: &str, start: i64, end: i64) -> rusqlite::Result<Self> {
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![start, end])?;
        let window = start as f64..=end as f64;
        let mut samples = Vec::new();
        let mut sources: Vec<Vec<u8>> = Vec::new();
        let mut source = 0;
        while let Some(row) = rows.next()? {
            let Some(t) = row.get::<_, Option<f64>>(0)?.filter(|t| window.contains(t)) else {
                continue;
            };
            let counter = |column| match row.get_ref(column)? {
                ValueRef::Integer(bytes) if bytes >= 0 => Ok(Some(bytes)),
                _ => Ok::<_, rusqlite::Error>(None),
            };
            let counters = counter(1)?.zip(counter(2)?);
            let name = match row.get_ref(3)? {
                ValueRef::Text(name) | ValueRef::Blob(name) => name,
                _ => b"",
            };
            // The source hardly ever changes from one sample to the next.
            if sources.get(source).is_none_or(|known| known != name) {
                source = sources
                    .iter()
                    .position(|known| known == name)
                    .unwrap_or_else(|| {
                        sources.push(name.to_vec());
                        sources.len() - 1
                    });
            }
            let mut gauges = [f64::NAN; N];
            for (index, gauge) in gauges.iter_mut().enumerate() {
                *gauge = row.get::<_, Option<f64>>(4 + index)?.unwrap_or(f64::NAN);
            }
            samples.push(Sample {
                t,
                counters,
                source,
                gauges,
            });
        }
        // Text order differs from time order only where the format changed.
        samples.sort_by(|a, b| a.t.total_cmp(&b.t));
        Ok(Self { samples, sources })
    }

    /// Visits every instant in time order.
    ///
    /// Simultaneous measurements are collapsed before taking differences. A
    /// corrupt or conflicting measurement breaks the interval on either side of
    /// it. So does a change of counter source: totals over different interfaces
    /// are not comparable, and a lower total after the change would look like a
    /// counter reset.
    fn for_each(&self, mut visit: impl FnMut(&Observation<'_, N>)) {
        let mut before: Option<(f64, &[u8], Option<Counters>)> = None;
        for samples in self.samples.chunk_by(|a, b| a.t == b.t) {
            let first = &samples[0];
            let mut source = self.sources[first.source].as_slice();
            let mut invalid = 0;
            let mut conflict = false;
            for sample in samples {
                invalid += usize::from(sample.counters.is_none());
                conflict |= sample.counters != first.counters || sample.source != first.source;
                source = source.min(&self.sources[sample.source]);
            }
            let counters = first.counters.filter(|_| invalid == 0 && !conflict);
            visit(&Observation {
                t: first.t,
                samples,
                unnamed_source: source.is_empty(),
                invalid,
                conflict,
                counters,
                previous: before
                    .filter(|(_, previous_source, _)| *previous_source == source)
                    .and_then(|(_, _, counters)| counters),
                duration: before.map_or(0.0, |(t, _, _)| first.t - t),
            });
            before = Some((first.t, source, counters));
        }
    }
}

/// Adds floating point numbers exactly like SQLite's `SUM`, `AVG` and `TOTAL`,
/// which use Kahan-Babuska-Neumaier summation.
#[derive(Clone, Copy, Default)]
struct Sum {
    sum: f64,
    error: f64,
    count: u64,
}

impl Sum {
    fn add(&mut self, value: f64) {
        let next = self.sum + value;
        self.error += if self.sum.abs() > value.abs() {
            (self.sum - next) + value
        } else {
            (value - next) + self.sum
        };
        self.sum = next;
        self.count += 1;
    }

    /// `None` without any values, like `SUM`.
    fn total(&self) -> Option<f64> {
        let error = if self.error.is_finite() {
            self.error
        } else {
            0.0
        };
        (self.count > 0).then_some(self.sum + error)
    }

    fn average(&self) -> Option<f64> {
        self.total().map(|total| total / self.count as f64)
    }
}

fn utc(t: f64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis((t * 1000.0).round() as i64).unwrap_or_default()
}

pub(super) fn daily_transfer(
    conn: &Connection,
    start: i64,
    end: i64,
) -> rusqlite::Result<TransferHistory> {
    #[derive(Default)]
    struct Day {
        number: i64,
        started_at: f64,
        received: Sum,
        sent: Sum,
        usable: bool,
        unnamed_source: bool,
    }
    let mut days: Vec<Day> = Vec::new();
    let (mut duplicates, mut conflicts, mut invalid, mut resets) = (0usize, 0usize, 0usize, 0usize);
    History::<0>::read(conn, COUNTER_SAMPLES, start, end)?.for_each(|seen| {
        let number = (seen.t / SECONDS_PER_DAY).floor() as i64;
        if days.last().is_none_or(|day| day.number != number) {
            days.push(Day {
                number,
                started_at: seen.t,
                ..Day::default()
            });
        }
        let day = days.last_mut().expect("a day was just added");
        day.usable |= seen.counters.is_some();
        day.unnamed_source |= seen.unnamed_source;
        if let Some((received, sent)) = seen.moved() {
            day.received.add(received as f64);
            day.sent.add(sent as f64);
        }
        invalid += seen.invalid;
        if seen.invalid == 0 {
            if seen.conflict {
                conflicts += 1;
            } else {
                duplicates += seen.samples.len() - 1;
            }
        }
        if let Some(((rx, tx), (prev_rx, prev_tx))) = seen.counters.zip(seen.previous) {
            resets += usize::from(rx < prev_rx) + usize::from(tx < prev_tx);
        }
    });
    let date = |day: &Day| utc(day.started_at).format("%Y-%m-%d").to_string();
    // Last day with samples that also counted tunnels, bridges and veth pairs.
    let overcounted_through = days.iter().rfind(|day| day.unnamed_source).map(date);
    let days = days
        .iter()
        .filter(|day| day.usable)
        .map(|day| TransferDay {
            date: date(day),
            downloaded_bytes: day.received.total(),
            uploaded_bytes: day.sent.total(),
        })
        .collect();
    Ok(TransferHistory {
        days,
        duplicate_samples: duplicates,
        conflicting_samples: conflicts,
        invalid_samples: invalid,
        counter_resets: resets,
        overcounted_through,
    })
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
    let mut found: Option<Throughput> = None;
    History::<0>::read(conn, COUNTER_SAMPLES, start, end)?.for_each(|seen| {
        if seen.unnamed_source || !(30.0..=300.0).contains(&seen.duration) {
            return;
        }
        if let Some((received, sent)) = seen.moved() {
            let rx = received as f64 / seen.duration;
            let tx = sent as f64 / seen.duration;
            let peak = found.unwrap_or_default();
            found = Some(Throughput {
                peak_rx: peak.peak_rx.max(rx),
                peak_tx: peak.peak_tx.max(tx),
                latest_rx: rx,
                latest_tx: tx,
            });
        }
    });
    Ok(found)
}

pub(super) fn capacity(
    conn: &Connection,
    start: i64,
    end: i64,
) -> rusqlite::Result<Vec<CapacitySample>> {
    #[derive(Default)]
    struct Bucket {
        number: i64,
        latest: f64,
        gauges: [Sum; GAUGES],
        received: i128,
        sent: i128,
        measured_seconds: Sum,
    }
    let mut buckets: Vec<Bucket> = Vec::new();
    History::<GAUGES>::read(conn, CAPACITY_SAMPLES, start, end)?.for_each(|seen| {
        let number = (seen.t / CAPACITY_BUCKET_SECONDS) as i64;
        if buckets.last().is_none_or(|bucket| bucket.number != number) {
            buckets.push(Bucket {
                number,
                ..Bucket::default()
            });
        }
        let bucket = buckets.last_mut().expect("a bucket was just added");
        bucket.latest = seen.t;
        for (index, gauge) in bucket.gauges.iter_mut().enumerate() {
            let mut simultaneous = Sum::default();
            for sample in seen.samples {
                if !sample.gauges[index].is_nan() {
                    simultaneous.add(sample.gauges[index]);
                }
            }
            if let Some(average) = simultaneous.average() {
                gauge.add(average);
            }
        }
        if let Some((received, sent)) = seen.moved() {
            bucket.received += i128::from(received);
            bucket.sent += i128::from(sent);
            bucket.measured_seconds.add(seen.duration);
        }
    });
    Ok(buckets
        .iter()
        .map(|bucket| {
            let [cpu, mem_used, mem_total, disk_read, disk_write] =
                bucket.gauges.map(|gauge| gauge.average());
            let rate = |bytes: i128| {
                bucket
                    .measured_seconds
                    .total()
                    .map(|seconds| bytes as f64 / seconds)
            };
            CapacitySample {
                timestamp: utc(bucket.latest)
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
                cpu_avg: cpu,
                mem_used_gb: mem_used,
                mem_total_gb: mem_total,
                disk_read_bps: disk_read,
                disk_write_bps: disk_write,
                net_rx_bps: rate(bucket.received),
                net_tx_bps: rate(bucket.sent),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value, Value};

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
        let result = to_value(daily_transfer(&db, 1767225600, 1768003200).unwrap()).unwrap();
        assert_eq!(result["days"].as_array().unwrap().len(), 3);
        assert_eq!(result["days"][0]["downloaded_bytes"], Value::Null);
        assert_eq!(result["days"][1]["downloaded_bytes"], 10000.0);
        assert_eq!(result["days"][2]["downloaded_bytes"], 0.0);
        assert_eq!(result["duplicate_samples"], 1);
        assert_eq!(result["counter_resets"], 1);
        let trends = to_value(capacity(&db, 1767225600, 1768003200).unwrap()).unwrap();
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
        let usage = to_value(daily_transfer(&db, start, end).unwrap()).unwrap();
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

    /// The SQL this module used before, kept as the reference for the parity
    /// tests and the benchmark.
    mod before {
        use super::*;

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

        pub(super) fn daily_transfer(
            conn: &Connection,
            start: i64,
            end: i64,
        ) -> rusqlite::Result<Value> {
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

        /// Peak and latest rates between `start` and `end`. `None` without a usable
        /// interval. Long gaps are skipped because their average hides the peak.
        pub(super) fn throughput(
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
                    (Some(peak_rx), Some(peak_tx), Some(latest_rx), Some(latest_tx)) => {
                        Some(Throughput {
                            peak_rx,
                            peak_tx,
                            latest_rx,
                            latest_tx,
                        })
                    }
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
    }

    const TABLE: &str = "CREATE TABLE metrics_history(
        id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp DATETIME DEFAULT CURRENT_TIMESTAMP,
        cpu_avg REAL DEFAULT 0, mem_used_gb REAL DEFAULT 0, mem_total_gb REAL DEFAULT 0,
        disk_read_bps REAL DEFAULT 0, disk_write_bps REAL DEFAULT 0,
        net_rx_bytes INTEGER DEFAULT 0, net_tx_bytes INTEGER DEFAULT 0,
        load_avg_1 REAL DEFAULT 0, active_conns INTEGER DEFAULT 0, net_counter_source TEXT);
        CREATE INDEX idx_metrics_history_ts ON metrics_history(timestamp);
        CREATE INDEX idx_metrics_history_ts_id ON metrics_history(timestamp DESC, id DESC);";
    const START: i64 = 1_767_225_600; // 2026-01-01T00:00:00Z

    fn assert_matches_sql(db: &Connection, start: i64, end: i64, context: &str) {
        assert_eq!(
            to_value(daily_transfer(db, start, end).unwrap()).unwrap(),
            before::daily_transfer(db, start, end).unwrap(),
            "daily_transfer {context} {start}..{end}"
        );
        assert_eq!(
            to_value(capacity(db, start, end).unwrap()).unwrap(),
            before::capacity(db, start, end).unwrap(),
            "capacity {context} {start}..{end}"
        );
        assert_eq!(
            throughput(db, start, end).unwrap(),
            before::throughput(db, start, end).unwrap(),
            "throughput {context} {start}..{end}"
        );
    }

    #[test]
    fn matches_the_previous_sql_on_messy_history() {
        // A fixed linear congruential generator keeps the histories reproducible.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut random = move |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        for history in 0..40 {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(TABLE).unwrap();
            let mut insert = db
                .prepare(
                    "INSERT INTO metrics_history (timestamp, net_rx_bytes, net_tx_bytes,
                         net_counter_source, cpu_avg, mem_used_gb, mem_total_gb, disk_read_bps,
                         disk_write_bps) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 32, ?7, ?8)",
                )
                .unwrap();
            let mut at = START * 1000 + random(100_000_000) as i64;
            let (mut rx, mut tx) = (random(1 << 45) as i64, random(1 << 45) as i64);
            for _ in 0..400 {
                at += match random(12) {
                    0 => 0,
                    1 => random(1_500) as i64,
                    2 => random(40_000_000) as i64,
                    3 => 30_000,
                    4 => 300_000,
                    _ => 60_000 + random(90_000) as i64,
                };
                if random(25) == 0 {
                    (rx, tx) = (random(1_000) as i64, random(1_000) as i64);
                }
                if random(3) != 0 {
                    rx += random(1 << 33) as i64;
                    tx += random(1 << 31) as i64;
                }
                let time = chrono::DateTime::from_timestamp_millis(at).unwrap();
                let offset = |hours| time + chrono::Duration::hours(hours);
                let timestamp = match random(9) {
                    0 => time.to_rfc3339(),
                    1 => offset(14).format("%Y-%m-%dT%H:%M:%S%.3f+14:00").to_string(),
                    2 => offset(-12)
                        .format("%Y-%m-%d %H:%M:%S%.3f-12:00")
                        .to_string(),
                    3 => time.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                    4 if random(8) == 0 => "not a date".to_string(),
                    _ => time.format("%Y-%m-%d %H:%M:%S").to_string(),
                };
                let source = match random(10) {
                    0 => None,
                    1 => Some("eth0,eth1"),
                    2 => Some(""),
                    _ => Some("eth0"),
                };
                let gauge = |value: u64| (!value.is_multiple_of(11)).then_some(value as f64 / 7.0);
                let stored_rx: rusqlite::types::Value = match random(30) {
                    0 => rusqlite::types::Value::Null,
                    1 => (-1i64).into(),
                    2 => 1.5f64.into(),
                    3 => "corrupt".to_string().into(),
                    _ => rx.into(),
                };
                for _ in 0..if random(10) == 0 { 2 } else { 1 } {
                    insert
                        .execute(params![
                            timestamp,
                            stored_rx,
                            if random(60) == 0 { tx + 1 } else { tx },
                            source,
                            gauge(random(700)),
                            gauge(random(9_000)),
                            gauge(random(1 << 30)),
                            gauge(random(1 << 30)),
                        ])
                        .unwrap();
                }
            }
            drop(insert);
            let last = at / 1000;
            let context = format!("history {history}");
            assert_matches_sql(&db, START, last + 1, &context);
            for _ in 0..6 {
                let start = START + random((last - START) as u64) as i64;
                let end = start + random(20 * 86_400) as i64;
                assert_matches_sql(&db, start, end, &context);
            }
        }
    }

    #[test]
    fn the_timestamp_range_keeps_every_sample_of_the_window() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLE).unwrap();
        let end = START + 5 * 86_400;
        let mut inside = 0;
        {
            let mut insert = db
                .prepare("INSERT INTO metrics_history (timestamp) VALUES (?1)")
                .unwrap();
            // Both ends of the window fall on midnight. Also try the seconds
            // around them, and every offset that SQLite parses.
            for instant in [START, START + 1, START + 43_200, end - 1, end] {
                let utc = chrono::DateTime::from_timestamp(instant, 0).unwrap();
                insert
                    .execute([utc.format("%Y-%m-%d %H:%M:%S").to_string()])
                    .unwrap();
                insert.execute([utc.to_rfc3339()]).unwrap();
                inside += 2;
                for minutes in (-14 * 60 - 59..=14 * 60 + 59).step_by(7) {
                    let local = utc + chrono::Duration::minutes(minutes);
                    let sign = if minutes < 0 { '-' } else { '+' };
                    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
                    for separator in [' ', 'T'] {
                        let (date, time) = (local.format("%Y-%m-%d"), local.format("%H:%M:%S"));
                        insert
                            .execute([format!("{date}{separator}{time}{sign}{hours:02}:{rest:02}")])
                            .unwrap();
                        inside += 1;
                    }
                }
            }
        }
        let read = |start, end| {
            History::<0>::read(&db, COUNTER_SAMPLES, start, end)
                .unwrap()
                .samples
                .len()
        };
        let parsed: i64 = db
            .query_row(
                "SELECT COUNT(unixepoch(timestamp)) FROM metrics_history",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parsed, inside);
        assert_eq!(read(START, end) as i64, inside);
        // An end past the last date SQLite can print leaves the range open.
        assert_eq!(read(START, i64::MAX) as i64, inside);
        assert_eq!(read(end + 1, i64::MAX), 0);
    }

    #[test]
    fn a_past_window_searches_only_its_own_range_of_the_index() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLE).unwrap();
        for sql in [COUNTER_SAMPLES, CAPACITY_SAMPLES] {
            let plan: String = db
                .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [0, 0], |r| r.get(3))
                .unwrap();
            assert!(plan.contains("(timestamp>? AND timestamp<?)"), "{plan}");
        }
    }

    #[test]
    fn an_empty_history_has_no_totals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLE).unwrap();
        assert_matches_sql(&db, START, START + 86_400, "empty");
        assert_eq!(throughput(&db, START, START + 86_400).unwrap(), None);
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_2c_metrics_rollup() {
        use std::time::{Duration, Instant};
        fn best(mut query: impl FnMut()) -> Duration {
            (0..7)
                .map(|_| {
                    let started = Instant::now();
                    query();
                    started.elapsed()
                })
                .min()
                .unwrap()
        }
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(TABLE).unwrap();
        db.execute_batch(
            "WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM seq WHERE i < 49999)
             INSERT INTO metrics_history (timestamp, cpu_avg, mem_used_gb, mem_total_gb,
                 disk_read_bps, disk_write_bps, net_rx_bytes, net_tx_bytes, net_counter_source)
             SELECT datetime(1767225600 + i * 155, 'unixepoch'), i % 100, 8.0 + i % 7, 32,
                 i % 1000, i % 500, i * 100000 + (i % 13) * 50, i * 40000 + (i % 7) * 30, 'eth0'
             FROM seq;",
        )
        .unwrap();
        let bench = |table: &str| {
            println!("50,000 samples over 90 days, {table}, time per call:");
            for (window, start, end) in [
                ("last 90 days", START, START + 90 * 86_400),
                ("last 30 days", START + 60 * 86_400, START + 90 * 86_400),
                ("one past day", START + 5 * 86_400, START + 6 * 86_400),
            ] {
                assert_matches_sql(&db, start, end, window);
                let report = |name: &str, was: Duration, now: Duration| {
                    println!(
                        "bench_2c {name:<15} {window:<13} BEFORE {was:>10.1?}  AFTER {now:>10.1?}  speedup {:.1}x",
                        was.as_secs_f64() / now.as_secs_f64()
                    );
                };
                report(
                    "daily_transfer",
                    best(|| drop(before::daily_transfer(&db, start, end).unwrap())),
                    best(|| drop(daily_transfer(&db, start, end).unwrap())),
                );
                report(
                    "throughput",
                    best(|| {
                        before::throughput(&db, start, end).unwrap();
                    }),
                    best(|| {
                        throughput(&db, start, end).unwrap();
                    }),
                );
                report(
                    "capacity",
                    best(|| drop(before::capacity(&db, start, end).unwrap())),
                    best(|| drop(capacity(&db, start, end).unwrap())),
                );
            }
        };
        bench("indexed by timestamp");
        db.execute_batch(
            "CREATE INDEX covering ON metrics_history(timestamp, net_rx_bytes, net_tx_bytes,
                 net_counter_source, cpu_avg, mem_used_gb, mem_total_gb, disk_read_bps,
                 disk_write_bps)",
        )
        .unwrap();
        bench("with a covering index");
    }
}
