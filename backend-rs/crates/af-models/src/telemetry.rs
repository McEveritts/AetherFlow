use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ─────────────────────────────────────────────────────────────────────────────
// Hardware & System Telemetry Models
// ─────────────────────────────────────────────────────────────────────────────

// These bodies also arrive from paired servers on other releases, so every struct
// reads a missing field as its default and ignores a field it does not know.

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct CpuInfo {
    pub vendor: String,
    pub model: String,
    pub cores: u32,
    pub threads: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MemoryInfo {
    pub total_bytes: i64,
    #[serde(skip_serializing_if = "crate::is_zero_i32")]
    pub banks: i32,
    #[serde(rename = "type")]
    pub mem_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct GpuInfo {
    pub vendor: String,
    pub product: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub driver: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct NetworkInfo {
    pub name: String,
    pub mac: String,
    pub vendor: String,
    pub product: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct StorageInfo {
    pub name: String,
    pub model: String,
    pub size_bytes: u64,
    pub drive_type: String,
    pub is_removable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct HardwareReport {
    pub system_vendor: String,
    pub system_product: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<CpuInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<NetworkInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub storage: Vec<StorageInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ProcessInfo {
    pub pid: i32,
    pub name: String,
    pub cpu: f64,
    pub mem: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct GpuMetric {
    pub index: usize,
    pub name: String,
    pub usage_pct: f64,
    /// MiB.
    pub memory_total: f64,
    /// MiB.
    pub memory_used: f64,
    pub temp: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DiskPartition {
    pub mount_point: String,
    pub device: String,
    pub fs_type: String,
    pub total_gb: f64,
    pub used_gb: f64,
    pub free_gb: f64,
    pub used_pct: f64,
}

/// Memory or swap in GiB. A total of zero means the host reported none.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct MemoryUsage {
    pub total: f64,
    pub used: f64,
}

impl MemoryUsage {
    /// Used share from 0 to 100, or `None` when the host reported no total.
    pub fn used_pct(&self) -> Option<f64> {
        (self.total > 0.0).then(|| self.used / self.total * 100.0)
    }
}

/// All counted file systems together, in GiB.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DiskSpace {
    pub total: f64,
    pub used: f64,
    pub free: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DiskIoRates {
    pub read_bytes_sec: f64,
    pub write_bytes_sec: f64,
}

/// Bytes since boot over all counted interfaces.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct NetworkByteTotals {
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetworkInterfaceMetric {
    pub name: String,
    /// Release 4.1.0 and earlier send neither `kind` nor `counted`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Whether this interface is part of the host totals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted: Option<bool>,
    /// Bytes per second. Null until a second sample exists.
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetworkMetrics {
    pub interfaces: Vec<NetworkInterfaceMetric>,
    /// Formatted host rate, for example `1.2 MB/s`.
    pub down: String,
    pub up: String,
    /// Identifies the set of counted interfaces.
    pub counter_source: String,
    pub active_connections: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SystemMetrics {
    pub cpu_usage: f64,
    pub per_core_cpu: Vec<f64>,
    pub cpu_freq_mhz: f64,
    pub disk_space: DiskSpace,
    pub disks: Vec<DiskPartition>,
    pub disk_io: DiskIoRates,
    pub services: HashMap<String, bool>,
    pub memory: MemoryUsage,
    pub swap: MemoryUsage,
    pub network: NetworkMetrics,
    pub total_net_bytes: NetworkByteTotals,
    pub uptime: String,
    pub load_average: Vec<f64>,
    pub processes: Vec<ProcessInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuMetric>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Metrics History, Transfer & Predictions
// ─────────────────────────────────────────────────────────────────────────────

/// One stored sample: `GET /api/v1/auth/system/metrics/history`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct MetricsHistoryRow {
    pub id: i64,
    pub timestamp: String,
    /// The same instant as `timestamp`, under its other public name.
    pub recorded_at: String,
    pub cpu_avg: f64,
    /// The same value as `cpu_avg`.
    pub cpu_usage: f64,
    pub mem_used_gb: f64,
    pub mem_total_gb: f64,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    /// Host counters since boot, not a rate.
    pub net_rx_bytes: i64,
    pub net_tx_bytes: i64,
    pub load_avg_1: f64,
    /// The same value as `load_avg_1`.
    pub load_1m: f64,
    pub active_conns: i64,
}

/// `GET /api/v1/auth/system/metrics/history?aggregate=daily_transfer`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TransferHistory {
    pub days: Vec<TransferDay>,
    pub duplicate_samples: usize,
    pub conflicting_samples: usize,
    pub invalid_samples: usize,
    pub counter_resets: usize,
    /// Last day whose samples also counted tunnels and bridges.
    pub overcounted_through: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TransferDay {
    /// UTC date, `YYYY-MM-DD`.
    pub date: String,
    /// Null when the day has no measured interval.
    pub downloaded_bytes: Option<f64>,
    pub uploaded_bytes: Option<f64>,
}

/// One time bucket of `GET /api/v1/auth/system/metrics/history?aggregate=capacity`.
/// A gauge is null when no sample in the bucket recorded it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CapacitySample {
    pub timestamp: String,
    pub cpu_avg: Option<f64>,
    pub mem_used_gb: Option<f64>,
    pub mem_total_gb: Option<f64>,
    pub disk_read_bps: Option<f64>,
    pub disk_write_bps: Option<f64>,
    pub net_rx_bps: Option<f64>,
    pub net_tx_bps: Option<f64>,
}

/// `GET /api/v1/auth/system/network/apps`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AppNetworkReport {
    pub days: i64,
    pub status: MeasurementStatus,
    /// Start of the first measured hour, or null when nothing was measured.
    pub measured_since: Option<String>,
    pub apps: Vec<AppNetworkTraffic>,
}

/// Whether per-app traffic is being measured.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementStatus {
    /// No sample has returned counters yet.
    #[default]
    Starting,
    Active,
    /// Accounting is on, but systemd reports no data. The kernel or container
    /// does not allow the BPF programs it needs.
    Unsupported,
    /// systemd could not be read, or accounting could not be turned on.
    Unavailable,
    /// Turned off with `AF_APP_NETWORK_ACCOUNTING=false`.
    Disabled,
    /// A state that only another release knows. This release never sends it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AppNetworkTraffic {
    pub id: String,
    pub name: String,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
    /// Current rate, or null when the last sample did not include the app.
    pub rx_bytes_sec: Option<f64>,
    pub tx_bytes_sec: Option<f64>,
}

/// `GET /api/v1/admin/ai/predictions` and `POST .../analyze`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ResourcePredictions {
    pub trend_summary: String,
    /// `increasing`, `decreasing`, `stable` or `critical`.
    pub cpu_trend: String,
    pub memory_trend: String,
    pub disk_trend: String,
    pub disk_io_trend: String,
    pub network_trend: String,
    pub days_until_disk_full: i64,
    pub anomalies: Vec<String>,
    pub warnings: Vec<String>,
    pub recommendations: Vec<String>,
    /// `cpu`, `memory`, `disk`, `network` or `none`.
    pub predicted_bottleneck: String,
    /// From 0 to 1. Missing when an older server passed on an AI answer without it.
    pub confidence_score: Option<f64>,
    pub generated_at: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// User, Session & Ingress Models
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub avatar_url: String,
    pub role: String,
    #[serde(skip)]
    pub google_id: String,
    pub is_oauth: bool,
    pub totp_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppIngressConfig {
    pub app_name: String,
    pub public_domain: String,
    pub external_access_enabled: bool,
    pub listen_port: i32,
    pub tls_enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for AppIngressConfig {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            app_name: String::new(),
            public_domain: String::new(),
            external_access_enabled: false,
            listen_port: 0,
            tls_enabled: false,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppRuntimeMeta {
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub configured_port: i32,
    #[serde(default, skip_serializing_if = "crate::is_zero_i32")]
    pub secondary_port: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url_base: String,
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod telemetry_tests;
