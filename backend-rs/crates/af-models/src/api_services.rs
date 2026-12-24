//! Bodies for the Services page, live telemetry, service logs, app launch,
//! blueprints, plugins and the bandwidth advisor.
//!
//! The dashboard also requests these from paired servers. Another release may
//! send fewer or more fields, so responses read a missing field as its default
//! and ignore an unknown one. States are plain strings for the same reason: a
//! state that only another release knows is shown as it is.
//!
//! Types that can hold a password, a token or a ticket do not derive `Debug`.

use crate::{PackageJobOutcomeRecord, SystemMetrics, MARKETPLACE_FALLBACK_PORT_RANGE};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

// ─────────────────────────────────────────────────────────────────────────────
// Service inventory
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /api/v1/auth/services`, by display name.
pub type ServiceInventory = BTreeMap<String, ServiceStatusItem>;

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ServiceStatusItem {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub status: String,
    pub uptime: String,
    pub version: String,
    pub managed_by: String,
    pub process: String,
    #[serde(skip_serializing_if = "crate::is_zero_i32")]
    pub default_port: i32,
    #[serde(skip_serializing_if = "crate::is_zero_i32")]
    pub active_port: i32,
    /// A credential. Only administrators receive it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub internal_domain: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub public_domain: String,
    pub external_access_enabled: bool,
    /// Missing means yes, so that a link never falls back to plain HTTP.
    #[serde(default = "crate::default_true")]
    pub tls_enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub web_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_scope: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub web_scheme: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bind_scope: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub control_scope: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ServiceComponentStatus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub installed_version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub latest_version: String,
    #[serde(skip_serializing_if = "crate::is_false")]
    pub update_available: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_checked_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub job_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub job_id: String,
    #[serde(skip_serializing_if = "crate::is_zero_i32")]
    pub progress: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub log_line: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub started_at: String,
    /// Terminal result of the most recent lifecycle job (authenticated view).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_job: Option<PackageJobOutcomeRecord>,
}

/// Names the service only, so that a logged inventory never contains a credential.
impl fmt::Debug for ServiceStatusItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ServiceStatusItem")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("process", &self.process)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ServiceComponentStatus {
    pub unit: String,
    pub role: String,
    pub status: String,
    pub configured: bool,
}

/// `POST /api/v1/admin/services/{name}/control`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ServiceControlRequest {
    pub action: String,
    #[serde(default)]
    pub managed_by: String,
    #[serde(default)]
    pub process: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ServiceControlReceipt {
    pub message: String,
    /// `completed`, or `accepted` for a restart that runs after the response.
    pub status: String,
    pub service: String,
    pub action: String,
    /// The unit to poll for an accepted restart, or null.
    pub job_unit: Option<String>,
}

/// A failure whose cause is only in the server log, under `error_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct DiagnosticFailure {
    pub code: String,
    pub message: String,
    /// Null when nothing was logged.
    pub error_id: Option<String>,
}

/// The connection config of the local Outline server. It grants full control
/// over that server.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct OutlineManagerConfig {
    pub manager_config: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// WebSocket frames
// ─────────────────────────────────────────────────────────────────────────────

/// A frame whose payload is in `data`. Package progress is not one of them: see
/// [`crate::PackageProgressEvent`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct LiveFrame<T> {
    #[serde(rename = "type")]
    pub kind: String,
    pub data: T,
}

impl<T> LiveFrame<T> {
    pub fn new(kind: &str, data: T) -> Self {
        Self {
            kind: kind.to_string(),
            data,
        }
    }
}

pub const METRICS_UPDATE_EVENT: &str = "METRICS_UPDATE";
pub const LOG_ENTRY_EVENT: &str = "LOG_ENTRY";

/// The payload of [`METRICS_UPDATE_EVENT`], sent about once a second.
///
/// The server fills it with borrowed data, which is why both fields are generic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TelemetryUpdate<System = SystemMetrics, Services = ServiceInventory> {
    pub system: System,
    /// Null until the server has read the services once, and for a paired server
    /// that may not read them.
    pub services: Option<Services>,
}

/// The payload of [`LOG_ENTRY_EVENT`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LogStreamEntry {
    pub timestamp: String,
    pub source: String,
    pub unit: String,
    /// `err`, `warning` or `info`.
    pub priority: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
}

/// Sent by the client to choose which lines it receives. An empty field matches all.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LogStreamFilter {
    pub source: String,
    pub unit: String,
    pub priority: String,
    pub keyword: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Service logs
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /api/v1/admin/logs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ServiceLogs {
    pub count: usize,
    pub logs: Vec<ServiceLogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ServiceLogEntry {
    pub timestamp: String,
    pub source: String,
    pub service: String,
    /// `CRIT`, `ERROR`, `WARN`, `INFO` or `DEBUG`.
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LogSources {
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LogBookmarks {
    pub bookmarks: Vec<LogBookmark>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LogBookmark {
    pub id: i64,
    pub log_source: String,
    pub log_line: String,
    pub timestamp: String,
    pub note: String,
    pub created_at: String,
}

// ─────────────────────────────────────────────────────────────────────────────
// App launch
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AppLaunchRequest {
    pub app: String,
    pub destination: String,
}

/// A one-time sign-in ticket for the app's own domain. Absent when the app opens
/// without one.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct AppLaunchTicket {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
}

// ─────────────────────────────────────────────────────────────────────────────
// App blueprints
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /api/v1/auth/blueprints`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BlueprintList {
    pub blueprints: Vec<BlueprintStatusView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct AppBlueprint {
    pub app_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub service_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category: String,
    pub default_port: i32,
    #[serde(default = "enabled")]
    pub supports_dynamic_port: bool,
    #[serde(default = "fallback_port_range")]
    pub fallback_port_range: [i32; 2],
    #[serde(skip_serializing_if = "String::is_empty")]
    pub port_env_var: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub port_config_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub web_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub health_check_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mutator_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub config_file_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub internal_domain: String,
    pub is_network_app: bool,
    pub dependencies: Vec<String>,
}

fn enabled() -> bool {
    true
}

fn fallback_port_range() -> [i32; 2] {
    MARKETPLACE_FALLBACK_PORT_RANGE
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BlueprintStatusView {
    #[serde(flatten)]
    pub blueprint: AppBlueprint,
    pub active_port: i32,
    pub port_reassigned: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub public_domain: String,
    pub external_access_enabled: bool,
    pub tls_enabled: bool,
}

/// `POST /api/v1/admin/blueprints/{app}/sync`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BlueprintSyncReceipt {
    pub message: String,
    pub result: BlueprintSetupResult,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BlueprintSetupResult {
    pub app_name: String,
    pub service_name: String,
    pub allocated_port: i32,
    pub default_port: i32,
    pub port_reassigned: bool,
    pub internal_domain: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub public_domain: String,
    pub external_access_enabled: bool,
    pub config_applied: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mutated_files: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unprivileged_skips: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub ingress_synced: bool,
    pub hosts_synced: bool,
    pub network_dns_synced: bool,
}

/// Why a blueprint sync stopped, and what it had already changed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BlueprintSyncFailure {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_id: Option<String>,
    pub failed_phase: String,
    pub partial_commit: bool,
    pub retryable: bool,
    /// Both lists repeat those of `result`, for skipped host writes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unprivileged_skips: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
    pub result: BlueprintSetupResult,
}

// ─────────────────────────────────────────────────────────────────────────────
// Plugins
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /api/v1/auth/plugins`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PluginCatalog {
    pub plugins: Vec<PluginRuntimeView>,
    /// Manifests that could not be loaded. Always empty for non-administrators.
    pub rejected: Vec<PluginRejection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PluginRejection {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginScopeRule {
    pub method: String,
    pub route: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PluginRuntimeView {
    pub id: String,
    pub name: String,
    pub version: String,
    pub sdk: String,
    pub contract_version: String,
    pub runtime_status: String,
    pub description: String,
    pub author: String,
    pub permissions: Vec<String>,
    pub granted_scopes: Vec<PluginScopeRule>,
    pub enabled: bool,
    pub status: String,
    pub healthy: bool,
    /// Administrators only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allocated_port: Option<u16>,
    pub health_path: String,
    pub ui_url: String,
    pub proxy_base_url: String,
    pub slot: String,
    pub capabilities: Vec<String>,
    pub last_health_at: Option<String>,
    /// Administrators only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `POST /api/v1/admin/plugins/{id}/control`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PluginControlRequest {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PluginControlReceipt {
    pub message: String,
    pub plugin: PluginRuntimeView,
}

// ─────────────────────────────────────────────────────────────────────────────
// Bandwidth advisor. All limits are KiB/s.
// ─────────────────────────────────────────────────────────────────────────────

/// `POST /api/v1/admin/ai/bandwidth/analyze`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct BandwidthRecommendation {
    pub recommended_upload_kbps: i64,
    pub recommended_download_kbps: i64,
    pub reasoning: String,
    /// From 0 to 1.
    pub confidence: f64,
    /// `healthy`, `congested` or `underutilized`.
    pub swarm_health: String,
    pub suggestions: Vec<String>,
}

/// `POST /api/v1/admin/ai/bandwidth/apply`. Zero means "unlimited" to the torrent
/// clients, so a limit that was left out is an error and never reads as zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BandwidthLimits {
    pub upload_kbps: i64,
    pub download_kbps: i64,
    /// `transmission`, `qbittorrent` or `deluge`. Absent means the running one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BandwidthReceipt {
    pub message: String,
    pub client: String,
    /// The same value as `client`.
    pub applied_client: String,
    pub upload_kbps: i64,
    pub download_kbps: i64,
    /// The same values as `upload_kbps` and `download_kbps`.
    pub upload_limit_kbps: i64,
    pub download_limit_kbps: i64,
    pub rpc_response: String,
}

/// Why the limits were not applied, or cannot be confirmed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BandwidthFailure {
    pub code: String,
    pub message: String,
    /// The torrent client may or may not have changed its limits.
    pub outcome_unknown: bool,
    /// Only one of the two limits was changed.
    pub partial_apply: bool,
    /// Whether the previous limits were confirmed after a failure. Null when no
    /// rollback was needed.
    pub rollback_verified: Option<bool>,
}

#[cfg(test)]
#[path = "api_services_tests.rs"]
mod tests;
