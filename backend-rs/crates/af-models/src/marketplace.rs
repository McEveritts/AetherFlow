use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::PackageChannelSpec;

/// Ports available for configurable marketplace apps when their default is busy.
pub const MARKETPLACE_FALLBACK_PORT_RANGE: [i32; 2] = [17000, 19999];
/// Secondary port role persisted for Rclone split-port GUI `--api-addr`.
pub const RCLONE_RC_API_PORT_ROLE: &str = "rc_api";
/// Preferred secondary RC API port for Rclone split-port GUI mode when GUI is not on 5573.
pub const RCLONE_DEFAULT_RC_API_PORT: i32 = 5573;
/// Alternate preferred secondary RC API port when Rclone's GUI itself is bound to 5573.
pub const RCLONE_ALT_RC_API_PORT: i32 = 5574;

// ─────────────────────────────────────────────────────────────────────────────
// Marketplace & Package Automation Models
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Package {
    pub name: String,
    pub label: String,
    pub description: String,
    pub lock_file: String,
    pub category: String,

    #[serde(default)]
    pub hits: i32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub service_type: String,
    #[serde(default)]
    pub service_name: String,
    #[serde(skip_serializing_if = "crate::is_zero_i32", default)]
    pub default_port: i32,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub web_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_scope: Option<String>,

    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_source: String,
    #[serde(default)]
    pub require_download_sha256: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_package: String,
    #[serde(default)]
    pub update_channel: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub version_command: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub version_regex: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub sandbox_profile: String,
    #[serde(
        rename = "sandbox_rw_paths",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    pub sandbox_read_write: Vec<String>,
    #[serde(
        rename = "sandbox_service_units",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    pub sandbox_service_ids: Vec<String>,

    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub installed_version: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub latest_version: String,
    #[serde(default)]
    pub update_available: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_checked_at: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_error: String,

    /// Non-stable update channels declared in `package_automation.json`
    /// (`channels`). Empty when the package only has the stable channel.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub update_channels: BTreeMap<String, PackageChannelSpec>,
    /// Channel the admin selected (`stable` or `nightly`). Empty = stable.
    /// After `apply_update_channel` it names the applied channel.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub selected_channel: String,
    /// Channel the installed build came from. Empty = stable/unknown.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub installed_channel: String,
    /// The applied non-stable channel's spec (set by `apply_update_channel`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub active_channel_spec: Option<PackageChannelSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PackageAutomation {
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_source: String,
    #[serde(default)]
    pub require_download_sha256: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_package: String,
    #[serde(default)]
    pub update_channel: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub version_command: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub version_regex: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub sandbox_profile: String,
    #[serde(
        rename = "sandbox_rw_paths",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    pub sandbox_read_write: Vec<String>,
    #[serde(
        rename = "sandbox_service_units",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    pub sandbox_service_ids: Vec<String>,
    /// Non-stable update channels (only `nightly` is accepted).
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub channels: BTreeMap<String, PackageChannelSpec>,
}

/// Applies the automation policy for a catalog entry, if one is defined.
pub fn merge_package_automation(package: &mut Package, automation: &PackageAutomation) {
    package.update_source = automation.update_source.clone();
    package.require_download_sha256 = automation.require_download_sha256;
    package.update_repo = automation.update_repo.clone();
    package.update_repo_url = automation.update_repo_url.clone();
    package.update_package = automation.update_package.clone();
    package.update_channel = automation.update_channel.clone();
    package.version_command = automation.version_command.clone();
    package.version_regex = automation.version_regex.clone();
    package.sandbox_profile = automation.sandbox_profile.clone();
    package.sandbox_read_write = automation.sandbox_read_write.clone();
    package.sandbox_service_ids = automation.sandbox_service_ids.clone();
    package.update_channels = automation.channels.clone();
}

/// The server resolved the app's launch target and found no usable route.
pub const APP_LAUNCH_SCOPE_UNAVAILABLE: &str = "unavailable";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MarketplaceApp {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job_id: Option<String>,
    pub id: String,
    pub name: String,
    pub desc: String,
    pub hits: i32,
    pub category: String,
    pub status: String,
    #[serde(skip_serializing_if = "crate::is_zero_i32", default)]
    pub default_port: i32,
    #[serde(skip_serializing_if = "crate::is_zero_i32", default)]
    pub active_port: i32,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub internal_domain: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub public_domain: String,
    #[serde(default)]
    pub external_access_enabled: bool,
    /// Missing means yes, so that a link never falls back to plain HTTP.
    #[serde(default = "crate::default_true")]
    pub tls_enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub web_path: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub bind_scope: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub web_scheme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_scope: Option<String>,
    pub progress: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub log_line: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub installed_version: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub latest_version: String,
    #[serde(default)]
    pub update_available: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_checked_at: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_url: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub update_error: String,
    #[serde(default)]
    pub inventory_known: bool,
    #[serde(skip_serializing_if = "crate::is_false", default)]
    pub inventory_authenticated: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub inventory_mode: String,
    /// True only on authenticated inventory when an uninstalled, idle package
    /// has positive AetherFlow retained-ownership evidence eligible for explicit
    /// purge via `POST /api/v1/admin/packages/:id/uninstall?purge=true`.
    #[serde(skip_serializing_if = "crate::is_false", default)]
    pub retained_data_present: bool,
    /// Terminal outcome of the most recent lifecycle job. Deliberately carries
    /// no error text because this catalog is served without authentication;
    /// failure detail is available from the authenticated progress endpoint.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_job: Option<MarketplaceJobOutcome>,
    /// Selectable update channels (`stable` first). Empty when the package has
    /// no non-stable channel; the UI then hides the channel selector. Catalog
    /// metadata, served in every inventory mode.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub update_channels: Vec<crate::PackageChannelOption>,
    /// Channel the admin selected. Authenticated inventory only.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub selected_channel: String,
    /// Channel the installed build came from. Authenticated inventory only.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub installed_channel: String,
}

pub const INVENTORY_MODE_AUTHENTICATED: &str = "authenticated";
pub const INVENTORY_MODE_PUBLIC_REDACTED: &str = "public_redacted";
pub const INVENTORY_MODE_HEADER: &str = "X-AetherFlow-Inventory-Mode";
pub const INVENTORY_AUTHENTICATED_HEADER: &str = "X-AetherFlow-Inventory-Authenticated";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MarketplaceJobOutcome {
    pub job_id: String,
    pub action: String,
    /// `completed` or `failed`.
    pub status: String,
    pub started_at: String,
    pub finished_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_summary: Option<String>,
}

pub type MarketplaceLastJob = MarketplaceJobOutcome;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PackageLifecycleRecord {
    pub package_id: String,
    pub job_id: String,
    pub action: String,
    pub status: String,
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub service_units: Vec<String>,
    #[serde(default)]
    pub failure_category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageJobOutcomeRecord {
    pub job_id: String,
    pub package_id: String,
    pub action: String,
    /// completed, failed, or interrupted (completion could not be confirmed).
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub message: String,
    pub started_at: String,
    pub finished_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanitized_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved_version: Option<String>,
    /// Durable rollback/recovery confirmation for failed in-place operations
    /// (e.g. `"prior_state_verified"`). Empty/None always fails closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_state: Option<String>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Marketplace responses and requests
// ─────────────────────────────────────────────────────────────────────────────

/// A catalog entry for callers without a session. It carries catalog metadata
/// only. Readers decode it as a [`MarketplaceApp`], whose field names it shares.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct PublicMarketplaceApp {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub hits: i32,
    pub category: String,
    pub status: String,
    #[serde(skip_serializing_if = "crate::is_zero_i32")]
    pub default_port: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub web_path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub update_channels: Vec<crate::PackageChannelOption>,
    pub inventory_known: bool,
    pub inventory_authenticated: bool,
    pub inventory_mode: String,
}

/// `GET /api/v1/auth/packages/{id}/progress`: the running job, else the last
/// one, else `idle`. Each state sends only the fields it has.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageProgress {
    pub package_id: String,
    /// `idle`, `completed`, `failed`, `interrupted`, or the state of a running job.
    pub status: String,
    pub progress: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_job: Option<PackageJobOutcomeRecord>,
}

pub const PACKAGE_PROGRESS_EVENT: &str = "package:progress";

/// The WebSocket frame for one step or the end of a package job.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageProgressEvent {
    /// Always [`PACKAGE_PROGRESS_EVENT`].
    #[serde(rename = "type")]
    pub kind: String,
    pub package_id: String,
    pub job_id: String,
    pub action: String,
    pub status: String,
    pub progress: i32,
    pub line: String,
    pub started_at: String,
    /// Set on the last frame of a job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub achieved_version: Option<String>,
}

/// The optional body of an install or update request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageTargetRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_target_version: Option<String>,
    /// Another name for `expected_target_version`, which wins when both are set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
}

/// The answer to an accepted install, update, reinstall or uninstall.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageLifecycleReceipt {
    pub message: String,
    pub package: String,
    pub status: String,
    pub action: String,
    pub started_at: String,
    pub job_id: String,
    pub purge: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PackageChannelRequest {
    pub channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageChannelSelection {
    pub package: String,
    pub selected_channel: String,
    pub installed_channel: String,
    pub update_channels: Vec<crate::PackageChannelOption>,
}

/// What the last upstream check found for one installed package.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageUpdate {
    pub package_id: String,
    pub installed: bool,
    pub installed_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub checked_at: String,
    pub release_url: String,
    pub error: String,
    pub source_key: String,
    /// The next three are only part of the list of all packages.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_source_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub update_url: String,
}

/// `POST /api/v1/admin/packages/updates/check`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageUpdateList {
    pub message: String,
    pub updates: Vec<PackageUpdate>,
    pub updates_available: usize,
}

/// The answer to an update check of one package. The versions and links are null
/// when the package has no upstream to check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PackageUpdateCheck {
    pub message: String,
    pub package: String,
    pub update_available: bool,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_url: Option<String>,
    pub release_url: Option<String>,
    pub update_repo_url: Option<String>,
    pub update_source_key: Option<String>,
    pub checked_at: Option<String>,
    pub last_error: Option<String>,
    pub error: Option<String>,
    pub update: Option<PackageUpdate>,
}

#[cfg(test)]
#[path = "marketplace_tests.rs"]
mod marketplace_tests;
