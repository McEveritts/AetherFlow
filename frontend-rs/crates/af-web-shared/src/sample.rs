//! One measurement of the host, and how live, stored and averaged rows become one.
//! The app keeps recent samples across tabs; Overview draws them.
use af_web_core::models::{CapacitySample, MetricsHistoryRow, SystemMetrics};

/// The most samples a history keeps or asks the server for.
pub const MAX_HISTORY_SIZE: usize = 2400;

pub fn ratio(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    used.zip(total)
        .filter(|(_, total)| *total > 0.0)
        .map(|(used, total)| used / total * 100.0)
}

/// Bytes per second from the host rate that the server formats, such as `1.2 MB/s`.
pub fn parse_rate(formatted: &str) -> Option<f64> {
    let raw = formatted.trim();
    if raw.is_empty() {
        return None;
    }
    let split = raw
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')
        .unwrap_or(raw.len());
    let n: f64 = raw[..split].parse().ok()?;
    let unit = raw[split..].trim();
    let multiplier = match unit.to_ascii_lowercase().as_str() {
        "kb/s" | "kib/s" => 1024.0,
        "mb/s" | "mib/s" => 1_048_576.0,
        "gb/s" | "gib/s" => 1_073_741_824.0,
        "tb/s" | "tib/s" => 1_099_511_627_776.0,
        "kbps" => 1000.0,
        "mbps" => 1_000_000.0,
        "gbps" => 1_000_000_000.0,
        "b/s" | "bps" | "" => 1.0,
        _ => return None,
    };
    let n = n * multiplier
        / if unit.ends_with("bps") && !unit.contains('B') {
            8.0
        } else {
            1.0
        };
    (n.is_finite() && n >= 0.0).then_some(n)
}

pub fn non_negative(value: Option<f64>) -> Option<f64> {
    value.filter(|n| n.is_finite() && *n >= 0.0)
}

fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub at: f64,
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub rx: Option<f64>,
    pub tx: Option<f64>,
    pub read: Option<f64>,
    pub write: Option<f64>,
    pub rx_total: Option<f64>,
    pub tx_total: Option<f64>,
}
impl Sample {
    pub(crate) fn record_live(history: &mut Vec<Self>, metrics: &SystemMetrics) {
        let sample = Self::live(metrics, now_ms());
        if history.last() == Some(&sample) {
            return;
        }
        history.push(sample);
        if history.len() > MAX_HISTORY_SIZE {
            history.drain(..history.len() - MAX_HISTORY_SIZE);
        }
    }

    pub fn live(metrics: &SystemMetrics, at: f64) -> Self {
        Self {
            at,
            cpu: non_negative(Some(metrics.cpu_usage)),
            memory: non_negative(metrics.memory.used_pct()),
            rx: parse_rate(&metrics.network.down),
            tx: parse_rate(&metrics.network.up),
            read: non_negative(Some(metrics.disk_io.read_bytes_sec)),
            write: non_negative(Some(metrics.disk_io.write_bytes_sec)),
            rx_total: Some(metrics.total_net_bytes.rx as f64),
            tx_total: Some(metrics.total_net_bytes.tx as f64),
        }
    }

    /// A stored sample has network counters only. Overview derives the rates.
    pub fn stored(row: &MetricsHistoryRow) -> Option<Self> {
        Some(Self {
            at: af_web_core::charts::parse_utc_timestamp_str_ms(&row.timestamp)?,
            cpu: non_negative(Some(row.cpu_avg)),
            memory: non_negative(ratio(Some(row.mem_used_gb), Some(row.mem_total_gb))),
            rx: None,
            tx: None,
            read: non_negative(Some(row.disk_read_bps)),
            write: non_negative(Some(row.disk_write_bps)),
            rx_total: non_negative(Some(row.net_rx_bytes as f64)),
            tx_total: non_negative(Some(row.net_tx_bytes as f64)),
        })
    }

    pub fn averaged(bucket: &CapacitySample) -> Option<Self> {
        Some(Self {
            at: af_web_core::charts::parse_utc_timestamp_str_ms(&bucket.timestamp)?,
            cpu: non_negative(bucket.cpu_avg),
            memory: non_negative(ratio(bucket.mem_used_gb, bucket.mem_total_gb)),
            rx: non_negative(bucket.net_rx_bps),
            tx: non_negative(bucket.net_tx_bps),
            read: non_negative(bucket.disk_read_bps),
            write: non_negative(bucket.disk_write_bps),
            rx_total: None,
            tx_total: None,
        })
    }

    pub fn metric(&self, key: &str) -> Option<f64> {
        match key {
            "memory" => self.memory,
            "rx" => self.rx,
            "tx" => self.tx,
            "read" => self.read,
            "write" => self.write,
            _ => self.cpu,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::models::{DiskIoRates, MemoryUsage, NetworkByteTotals, NetworkMetrics};

    #[test]
    fn a_live_sample_reads_every_metric() {
        let metrics = SystemMetrics {
            cpu_usage: 12.5,
            memory: MemoryUsage {
                total: 32.0,
                used: 8.0,
            },
            disk_io: DiskIoRates {
                read_bytes_sec: 100.0,
                write_bytes_sec: 200.0,
            },
            network: NetworkMetrics {
                down: "1.5 MB/s".into(),
                up: "2 KB/s".into(),
                ..Default::default()
            },
            total_net_bytes: NetworkByteTotals { rx: 5000, tx: 300 },
            ..Default::default()
        };
        assert_eq!(
            Sample::live(&metrics, 1000.0),
            Sample {
                at: 1000.0,
                cpu: Some(12.5),
                memory: Some(25.0),
                rx: Some(1_572_864.0),
                tx: Some(2048.0),
                read: Some(100.0),
                write: Some(200.0),
                rx_total: Some(5000.0),
                tx_total: Some(300.0),
            }
        );
        // Without a total there is no share to show, so the page says so.
        assert_eq!(Sample::live(&SystemMetrics::default(), 1.0).memory, None);
    }
}
