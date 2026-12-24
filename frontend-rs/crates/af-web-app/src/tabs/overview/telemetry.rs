//! Formatting, history samples and chart series shared by the overview widgets.
use af_web_core::models::{
    CapacitySample, HardwareReport, MetricsHistoryRow, ProcessInfo, SystemMetrics, TransferHistory,
};
use serde_json::{json, Value};

/// The server divides bytes by this for every `*_gb` field.
pub(super) const BYTES_PER_GIB: f64 = 1_073_741_824.0;

/// A field of a topology node. The topology map takes JSON.
pub(super) fn raw_text(value: &Value, paths: &[&str]) -> Option<String> {
    paths.iter().find_map(|path| {
        let value = value.pointer(path)?;
        value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| value.as_number().map(ToString::to_string))
    })
}
pub(super) fn list(value: &Value, paths: &[&str]) -> Vec<Value> {
    paths
        .iter()
        .find_map(|path| value.pointer(path).and_then(Value::as_array).cloned())
        .unwrap_or_default()
}
/// A name or label the host reported, or "Unavailable" when it is blank.
pub(super) fn label(locale: &str, reported: &str) -> String {
    let reported = reported.trim();
    af_web_core::i18n::translate(
        locale,
        if reported.is_empty() {
            "Unavailable"
        } else {
            reported
        },
    )
}
/// The processes, busiest first, as rows for the data grid.
pub(super) fn process_rows(processes: &[ProcessInfo]) -> Vec<Value> {
    let tenths = |value: f64| (value * 10.0).round() / 10.0;
    let mut busiest = processes.iter().collect::<Vec<_>>();
    busiest.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    busiest
        .into_iter()
        .map(|process| {
            json!({
                "pid": process.pid,
                "name": process.name,
                "cpu": tenths(process.cpu),
                "mem": tenths(process.mem),
            })
        })
        .collect()
}
pub(super) fn percent(value: Option<f64>) -> String {
    value
        .filter(|n| n.is_finite())
        .map(|n| {
            let tenths = (n * 10.0).round() / 10.0;
            let clean = if tenths == 0.0 {
                0.0
            } else if tenths.is_finite() {
                tenths
            } else {
                n
            };
            format!("{clean:.1}%")
        })
        .unwrap_or_else(|| "—".into())
}
pub(super) fn core_percent(value: Option<f64>) -> String {
    value
        .filter(|n| n.is_finite())
        .map(|n| format!("{:.0}%", n.clamp(0.0, 100.0).round()))
        .unwrap_or_else(|| "—".into())
}
pub(super) fn split_value_unit(formatted: &str) -> (&str, Option<&str>) {
    let trimmed = formatted.trim();
    if trimmed.is_empty() {
        return ("", None);
    }
    if let Some(prefix) = trimmed.strip_suffix('%') {
        let num = prefix.trim_end();
        if !num.is_empty() && num.as_bytes()[0].is_ascii_digit() {
            return (num, Some("%"));
        }
        return (trimmed, None);
    }
    if let Some((num, unit)) = trimmed.rsplit_once(char::is_whitespace) {
        let num = num.trim_end();
        let unit = unit.trim();
        if !num.is_empty()
            && !unit.is_empty()
            && num.as_bytes()[0].is_ascii_digit()
            && !unit.as_bytes()[0].is_ascii_digit()
        {
            return (num, Some(unit));
        }
    }
    (trimmed, None)
}
pub(super) fn cpu_model(hardware: &HardwareReport) -> &str {
    hardware.cpu.as_ref().map_or("", |cpu| cpu.model.as_str())
}
pub(super) fn cpu_thread_count(
    hardware: &HardwareReport,
    metrics: Option<&SystemMetrics>,
) -> Option<usize> {
    hardware
        .cpu
        .as_ref()
        .map(|cpu| cpu.threads as usize)
        .filter(|threads| *threads > 0)
        .or_else(|| {
            metrics
                .map(|metrics| metrics.per_core_cpu.len())
                .filter(|cores| *cores > 0)
        })
}
pub(super) fn collecting_samples_label(
    context: crate::state::AppContext,
    count: usize,
    window_label: &str,
) -> String {
    let count_str = count.to_string();
    if count == 1 {
        crate::tabs::l10n::tt_with(
            context,
            "Collecting · {count} sample · {window}",
            &[("count", &count_str), ("window", window_label)],
        )
    } else {
        crate::tabs::l10n::tt_with(
            context,
            "Collecting · {count} samples · {window}",
            &[("count", &count_str), ("window", window_label)],
        )
    }
}
pub(super) fn cpu_frequency_mhz(metrics: &SystemMetrics) -> Option<String> {
    (metrics.cpu_freq_mhz > 0.0).then(|| format!("{:.0} MHz", metrics.cpu_freq_mhz.round()))
}
pub(super) fn ratio(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    used.zip(total)
        .filter(|(_, total)| *total > 0.0)
        .map(|(used, total)| used / total * 100.0)
}
pub(super) fn bytes(locale: &str, value: Option<f64>) -> String {
    let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
        return af_web_core::i18n::translate(locale, "Unavailable");
    };
    af_web_core::charts::format_bytes_localized(value, locale)
}
pub(super) fn rate(locale: &str, value: Option<f64>) -> String {
    let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.0) else {
        return "—".into();
    };
    af_web_core::charts::format_rate_localized(value, locale)
}
/// Bytes per second from the host rate that the server formats, such as `1.2 MB/s`.
pub(super) fn parse_rate(formatted: &str) -> Option<f64> {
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

pub(super) const MAX_HISTORY_SIZE: usize = 2400;
pub(super) const GAP_THRESHOLD_MS: f64 = 120_000.0;
pub(super) const MAX_COUNTER_DELTA_GAP_MS: f64 = 300_000.0;
pub(super) const DEDUP_WINDOW_MS: f64 = 250.0;
pub(super) const DAILY_GAP_THRESHOLD_MS: f64 = 1.5 * 86_400_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TelemetryWindow {
    M1,
    #[default]
    M5,
    M15,
    H1,
    H6,
    H24,
}

impl TelemetryWindow {
    pub(super) const ALL: [Self; 6] =
        [Self::M1, Self::M5, Self::M15, Self::H1, Self::H6, Self::H24];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::M1 => "1m",
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::H1 => "1h",
            Self::H6 => "6h",
            Self::H24 => "24h",
        }
    }

    pub(super) fn span_ms(self) -> f64 {
        match self {
            Self::M1 => 60_000.0,
            Self::M5 => 5.0 * 60_000.0,
            Self::M15 => 15.0 * 60_000.0,
            Self::H1 => 60.0 * 60_000.0,
            Self::H6 => 6.0 * 60.0 * 60_000.0,
            Self::H24 => 24.0 * 60.0 * 60_000.0,
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1m" => Some(Self::M1),
            "5m" => Some(Self::M5),
            "15m" => Some(Self::M15),
            "1h" => Some(Self::H1),
            "6h" => Some(Self::H6),
            "24h" | "1d" => Some(Self::H24),
            _ => None,
        }
    }

    pub(super) fn from_url_or_default() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            crate::state::query_param("window")
                .or_else(|| crate::state::query_param("range"))
                .and_then(|raw| Self::parse(&raw))
                .unwrap_or_default()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::default()
        }
    }

    pub(super) fn history_url(self) -> String {
        format!(
            "/api/v1/auth/system/metrics/history?window={}&limit={MAX_HISTORY_SIZE}&downsample=1&target_points={MAX_HISTORY_SIZE}",
            self.key()
        )
    }

    pub(super) fn time_format(self) -> af_web_core::charts::ChartTimeFormat {
        match self {
            Self::H24 => af_web_core::charts::ChartTimeFormat::DateTime,
            _ => af_web_core::charts::ChartTimeFormat::Time,
        }
    }

    pub(super) fn last_label_key(self) -> &'static str {
        match self {
            Self::M1 => "Last 1 minute",
            Self::M5 => "Last 5 minutes",
            Self::M15 => "Last 15 minutes",
            Self::H1 => "Last 1 hour",
            Self::H6 => "Last 6 hours",
            Self::H24 => "Last 24 hours",
        }
    }
}

fn non_negative(value: Option<f64>) -> Option<f64> {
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
pub(crate) struct Sample {
    pub(super) at: f64,
    pub(super) cpu: Option<f64>,
    pub(super) memory: Option<f64>,
    pub(super) rx: Option<f64>,
    pub(super) tx: Option<f64>,
    pub(super) read: Option<f64>,
    pub(super) write: Option<f64>,
    pub(super) rx_total: Option<f64>,
    pub(super) tx_total: Option<f64>,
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

    pub(super) fn live(metrics: &SystemMetrics, at: f64) -> Self {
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

    /// A stored sample has network counters only. [`merge_samples`] derives the rates.
    pub(super) fn stored(row: &MetricsHistoryRow) -> Option<Self> {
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

    fn averaged(bucket: &CapacitySample) -> Option<Self> {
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

    pub(super) fn metric(&self, key: &str) -> Option<f64> {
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
pub(super) fn counter_delta(previous: Option<f64>, current: Option<f64>) -> Option<f64> {
    previous
        .zip(current)
        .filter(|(a, b)| a.is_finite() && b.is_finite() && *a >= 0.0 && b >= a)
        .map(|(a, b)| b - a)
}

/// Merge persisted and live samples with 250ms deduplication (preferring live),
/// gap-bounded counter-derived network rates (<= 5m gap, counter resets never
/// produce negative traffic), and exact requested window filtering.
pub(super) fn merge_samples(
    persisted: Vec<Sample>,
    live: Vec<Sample>,
    window: TelemetryWindow,
) -> Vec<Sample> {
    let mut tagged: Vec<(Sample, bool)> = persisted
        .into_iter()
        .map(|s| (s, false))
        .chain(live.into_iter().map(|s| (s, true)))
        .filter(|(s, _)| s.at.is_finite() && s.at > 0.0)
        .collect();
    if tagged.is_empty() {
        return vec![];
    }
    tagged
        .sort_by(|(a, a_live), (b, b_live)| a.at.total_cmp(&b.at).then_with(|| a_live.cmp(b_live)));
    let mut deduped: Vec<(Sample, bool)> = Vec::with_capacity(tagged.len());
    for (candidate, is_live) in tagged {
        if let Some((prev, prev_live)) = deduped.last_mut() {
            if (candidate.at - prev.at).abs() <= DEDUP_WINDOW_MS {
                if is_live || !*prev_live {
                    *prev = candidate;
                    *prev_live = is_live;
                }
                continue;
            }
        }
        deduped.push((candidate, is_live));
    }
    let mut samples: Vec<Sample> = deduped.into_iter().map(|(s, _)| s).collect();
    for i in 1..samples.len() {
        let dt_ms = samples[i].at - samples[i - 1].at;
        if dt_ms > 0.0 && dt_ms <= MAX_COUNTER_DELTA_GAP_MS {
            let elapsed = dt_ms / 1000.0;
            if samples[i].rx.is_none() {
                samples[i].rx = counter_delta(samples[i - 1].rx_total, samples[i].rx_total)
                    .map(|n| n / elapsed);
            }
            if samples[i].tx.is_none() {
                samples[i].tx = counter_delta(samples[i - 1].tx_total, samples[i].tx_total)
                    .map(|n| n / elapsed);
            }
        }
    }
    let span = window.span_ms();
    if let Some(latest) = samples.last().map(|s| s.at) {
        let cutoff = latest - span;
        samples.retain(|s| s.at >= cutoff);
    }
    if samples.len() > MAX_HISTORY_SIZE {
        samples.drain(..samples.len() - MAX_HISTORY_SIZE);
    }
    samples
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct CoverageSummary {
    pub(super) sample_count: usize,
    pub(super) observed_span_ms: f64,
    pub(super) requested_span_ms: f64,
    pub(super) gap_count: usize,
    pub(super) start_ms: Option<f64>,
    pub(super) end_ms: Option<f64>,
}

impl CoverageSummary {
    pub(super) fn is_sparse(&self) -> bool {
        self.sample_count < 2 || self.observed_span_ms <= 0.0
    }
}

pub(super) fn summarize_coverage(
    points: &[af_web_core::charts::Point],
    window: TelemetryWindow,
) -> CoverageSummary {
    let finite: Vec<_> = points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .collect();
    let sample_count = finite.len();
    let start_ms = finite.first().map(|p| p.x);
    let end_ms = finite.last().map(|p| p.x);
    let observed_span_ms = match (start_ms, end_ms) {
        (Some(start), Some(end)) if end >= start => end - start,
        _ => 0.0,
    };
    let mut gap_count = 0usize;
    for pair in finite.windows(2) {
        if pair[1].x - pair[0].x > GAP_THRESHOLD_MS {
            gap_count += 1;
        }
    }
    CoverageSummary {
        sample_count,
        observed_span_ms,
        requested_span_ms: window.span_ms(),
        gap_count,
        start_ms,
        end_ms,
    }
}

pub(super) fn disk_io_share(read: Option<f64>, write: Option<f64>) -> (Option<f64>, Option<f64>) {
    let r = read.filter(|v| v.is_finite() && *v >= 0.0);
    let w = write.filter(|v| v.is_finite() && *v >= 0.0);
    match (r, w) {
        (Some(r), Some(w)) => {
            let total = r + w;
            if total > 0.0 {
                let read_pct = r / total * 100.0;
                (Some(read_pct), Some((100.0 - read_pct).max(0.0)))
            } else {
                (None, None)
            }
        }
        _ => (None, None),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DailyUsage {
    pub(super) date: String,
    pub(super) date_ms: f64,
    pub(super) downloaded_bytes: Option<f64>,
    pub(super) uploaded_bytes: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DailyUsageSummary {
    pub(super) days: Vec<DailyUsage>,
    pub(super) duplicate_samples: usize,
    pub(super) conflicting_samples: usize,
    pub(super) invalid_samples: usize,
    pub(super) counter_resets: usize,
    /// Last day whose total also includes tunnel, bridge and container traffic.
    pub(super) overcounted_through: Option<String>,
}

impl DailyUsageSummary {
    pub(super) fn has_measured_interval(&self) -> bool {
        self.days
            .iter()
            .any(|d| d.downloaded_bytes.is_some() || d.uploaded_bytes.is_some())
    }

    pub(super) fn total_downloaded(&self) -> Option<f64> {
        self.has_measured_interval()
            .then(|| self.days.iter().filter_map(|d| d.downloaded_bytes).sum())
    }

    pub(super) fn total_uploaded(&self) -> Option<f64> {
        self.has_measured_interval()
            .then(|| self.days.iter().filter_map(|d| d.uploaded_bytes).sum())
    }

    pub(super) fn chart_series(
        &self,
    ) -> (
        Vec<af_web_core::charts::Point>,
        Vec<af_web_core::charts::Point>,
    ) {
        let mut down = Vec::new();
        let mut up = Vec::new();
        for day in &self.days {
            if let Some(rx) = day.downloaded_bytes {
                down.push(af_web_core::charts::Point {
                    x: day.date_ms,
                    y: rx,
                });
            }
            if let Some(tx) = day.uploaded_bytes {
                up.push(af_web_core::charts::Point {
                    x: day.date_ms,
                    y: tx,
                });
            }
        }
        (down, up)
    }
}

pub(super) fn daily_transfer_history_url(days: u32) -> String {
    format!("/api/v1/auth/system/metrics/history?days={days}&aggregate=daily_transfer")
}

pub(super) fn capacity_history_url() -> String {
    "/api/v1/admin/ai/predictions/history?days=30&aggregate=capacity".to_string()
}

/// A day whose date cannot be read counts as an invalid sample.
pub(super) fn daily_usage(history: &TransferHistory) -> DailyUsageSummary {
    use af_web_core::charts::{parse_utc_timestamp_str_ms, utc_date_from_ms};
    let mut invalid_samples = history.invalid_samples;
    let mut by_date = std::collections::BTreeMap::<String, DailyUsage>::new();
    for day in &history.days {
        let Some((date_ms, date)) = parse_utc_timestamp_str_ms(day.date.trim())
            .and_then(|date_ms| Some((date_ms, utc_date_from_ms(date_ms)?)))
        else {
            invalid_samples += 1;
            continue;
        };
        by_date.insert(
            date.clone(),
            DailyUsage {
                date,
                date_ms,
                downloaded_bytes: non_negative(day.downloaded_bytes),
                uploaded_bytes: non_negative(day.uploaded_bytes),
            },
        );
    }
    DailyUsageSummary {
        days: by_date.into_values().collect(),
        duplicate_samples: history.duplicate_samples,
        conflicting_samples: history.conflicting_samples,
        invalid_samples,
        counter_resets: history.counter_resets,
        overcounted_through: history.overcounted_through.clone(),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct CapacityHistorySeries {
    pub(super) cpu: Vec<af_web_core::charts::Point>,
    pub(super) memory: Vec<af_web_core::charts::Point>,
    pub(super) disk_io: Vec<af_web_core::charts::Point>,
    pub(super) network: Vec<af_web_core::charts::Point>,
    pub(super) observed_days: usize,
    pub(super) sample_count: usize,
}

/// Bounded 30-day CPU, memory, disk and network plots from the server's time buckets.
pub(super) fn capacity_history(buckets: &[CapacitySample]) -> CapacityHistorySeries {
    use af_web_core::charts::{lttb, utc_date_from_ms, Point};
    let mut parsed: Vec<Sample> = buckets.iter().filter_map(Sample::averaged).collect();
    if parsed.is_empty() {
        return CapacityHistorySeries::default();
    }
    parsed.sort_by(|a, b| a.at.total_cmp(&b.at));
    parsed.dedup_by(|a, b| a.at == b.at);

    let mut dates = std::collections::BTreeSet::new();
    let mut cpu = Vec::new();
    let mut memory = Vec::new();
    let mut disk_io = Vec::new();
    let mut network = Vec::new();

    for sample in &parsed {
        if let Some(day) = utc_date_from_ms(sample.at) {
            dates.insert(day);
        }
        if let Some(c) = sample.cpu {
            cpu.push(Point { x: sample.at, y: c });
        }
        if let Some(m) = sample.memory {
            memory.push(Point { x: sample.at, y: m });
        }
        if sample.read.is_some() || sample.write.is_some() {
            disk_io.push(Point {
                x: sample.at,
                y: sample.read.unwrap_or(0.0) + sample.write.unwrap_or(0.0),
            });
        }
        if let (Some(rx), Some(tx)) = (sample.rx, sample.tx) {
            network.push(Point {
                x: sample.at,
                y: rx + tx,
            });
        }
    }

    CapacityHistorySeries {
        cpu: lttb(&cpu, 240),
        memory: lttb(&memory, 240),
        disk_io: lttb(&disk_io, 240),
        network: lttb(&network, 240),
        observed_days: dates.len(),
        sample_count: parsed.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::models::{
        CpuInfo, DiskIoRates, MemoryUsage, NetworkByteTotals, NetworkMetrics, TransferDay,
    };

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

    #[test]
    fn counter_derived_network_rates_ignore_large_gaps_and_resets() {
        let row = |time: &str, net_rx_bytes, net_tx_bytes| {
            Sample::stored(&MetricsHistoryRow {
                timestamp: format!("2026-11-10 {time}"),
                net_rx_bytes,
                net_tx_bytes,
                ..Default::default()
            })
            .unwrap()
        };
        let rows = vec![
            row("01:00:00", 1000, 500),
            row("01:01:00", 7000, 3500),
            // Large gap (> 5m) -> must not fabricate averaged rate.
            row("01:11:00", 97000, 53500),
            // Counter reset -> must not produce negative rate.
            row("01:12:00", 200, 100),
        ];
        let merged = merge_samples(rows, vec![], TelemetryWindow::H1);
        assert_eq!(merged[1].rx, Some(100.0));
        assert_eq!(merged[1].tx, Some(50.0));
        assert_eq!(merged[2].rx, None);
        assert_eq!(merged[2].tx, None);
        assert_eq!(merged[3].rx, None);
        assert_eq!(merged[3].tx, None);
    }

    #[test]
    fn daily_usage_keeps_unobserved_and_zero_days_distinct() {
        let day = |date: &str, bytes: Option<f64>| TransferDay {
            date: date.into(),
            downloaded_bytes: bytes,
            uploaded_bytes: bytes,
        };
        let summary = daily_usage(&TransferHistory {
            days: vec![
                day("2026-11-12", Some(400.0)),
                day("2026-11-10", Some(0.0)),
                day("2026-11-13", None),
                day("someday", Some(9.0)),
            ],
            invalid_samples: 2,
            counter_resets: 1,
            overcounted_through: Some("2026-11-11".into()),
            ..Default::default()
        });
        let days = summary
            .days
            .iter()
            .map(|day| (day.date.as_str(), day.downloaded_bytes))
            .collect::<Vec<_>>();
        assert_eq!(
            days,
            [
                ("2026-11-10", Some(0.0)),
                ("2026-11-12", Some(400.0)),
                ("2026-11-13", None)
            ]
        );
        assert_eq!(summary.total_downloaded(), Some(400.0));
        assert_eq!((summary.invalid_samples, summary.counter_resets), (3, 1));
        assert_eq!(summary.overcounted_through.as_deref(), Some("2026-11-11"));

        let unmeasured = daily_usage(&TransferHistory {
            days: vec![day("2026-11-15", None)],
            ..Default::default()
        });
        assert!(!unmeasured.has_measured_interval());
        assert_eq!(unmeasured.total_downloaded(), None);
    }

    #[test]
    fn capacity_history_leaves_out_gauges_a_bucket_did_not_record() {
        let bucket = |day: u32| CapacitySample {
            timestamp: format!("2026-11-{day:02}T00:00:00Z"),
            ..Default::default()
        };
        let series = capacity_history(&[
            CapacitySample {
                cpu_avg: Some(20.0),
                mem_used_gb: Some(4.0),
                mem_total_gb: Some(16.0),
                disk_write_bps: Some(50.0),
                net_rx_bps: Some(10.0),
                net_tx_bps: Some(5.0),
                ..bucket(2)
            },
            CapacitySample {
                cpu_avg: Some(10.0),
                net_rx_bps: Some(10.0),
                ..bucket(1)
            },
        ]);
        let values = |points: &[af_web_core::charts::Point]| {
            points.iter().map(|point| point.y).collect::<Vec<_>>()
        };
        assert_eq!(values(&series.cpu), [10.0, 20.0]);
        assert_eq!(values(&series.memory), [25.0]);
        assert_eq!(values(&series.disk_io), [50.0]);
        assert_eq!(values(&series.network), [15.0]);
        assert_eq!((series.observed_days, series.sample_count), (2, 2));
    }

    #[test]
    fn processes_are_ranked_by_cpu_and_rounded() {
        let process = |pid, cpu| ProcessInfo {
            pid,
            name: format!("p{pid}"),
            cpu,
            mem: 1.26,
        };
        assert_eq!(
            process_rows(&[process(1, 0.04), process(2, 12.34)]),
            [
                json!({"pid": 2, "name": "p2", "cpu": 12.3, "mem": 1.3}),
                json!({"pid": 1, "name": "p1", "cpu": 0.0, "mem": 1.3})
            ]
        );
    }

    #[test]
    fn the_thread_count_falls_back_to_the_measured_cores() {
        let metrics = SystemMetrics {
            per_core_cpu: vec![1.0; 8],
            ..Default::default()
        };
        let reported = HardwareReport {
            cpu: Some(CpuInfo {
                threads: 16,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(cpu_thread_count(&reported, Some(&metrics)), Some(16));
        let blank = HardwareReport::default();
        assert_eq!(cpu_thread_count(&blank, Some(&metrics)), Some(8));
        assert_eq!(cpu_thread_count(&blank, None), None);
    }
}
